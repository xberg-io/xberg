//! Issue #4999: two optional-content layers sharing one `/Name`, one off and one on, must hide
//! only the off layer's text; layer identity is the object, not the name.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

fn marked(layer: &str, y: i32, text: &str) -> String {
    format!("/OC /{layer} BDC BT /F1 12 Tf 72 {y} Td ({text}) Tj ET EMC\n")
}

fn layers_pdf() -> Vec<u8> {
    let content = format!(
        "BT /F1 12 Tf 72 740 Td (BODYTEXT) Tj ET\n{}{}BT /F1 12 Tf 72 640 Td (control) Tj ET",
        marked("A", 700, "HIDDEN 100"),
        marked("B", 680, "VISIBLE 200"),
    );
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [6 0 R 7 0 R] /D << /OFF [6 0 R] >> >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /Properties << /A 6 0 R /B 7 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /OCG /Name (Text) >>".to_string(),
        "<< /Type /OCG /Name (Text) >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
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
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

#[test]
fn duplicate_layer_name_hides_only_the_off_object_in_markdown_and_plain() {
    let pdf = layers_pdf();
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let config = ExtractionConfig {
            output_format: output_format.clone(),
            use_cache: false,
            ocr_mode: xberg::OcrMode::Disabled,
            ..Default::default()
        };
        let content = extract_bytes_document_blocking(&pdf, "application/pdf", &config)
            .expect("layered PDF must extract")
            .content;
        assert!(
            content.contains("BODYTEXT"),
            "body text missing for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("VISIBLE 200"),
            "visible same-name layer dropped for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("control"),
            "control text missing for {output_format:?}: {content:?}"
        );
        assert!(
            !content.contains("HIDDEN 100"),
            "off layer text leaked for {output_format:?}: {content:?}"
        );
    }
}

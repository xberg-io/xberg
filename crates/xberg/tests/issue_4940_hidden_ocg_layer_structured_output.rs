//! Issue #4940: text inside an optional-content layer that is off by default (`/OCProperties/D`)
//! must be omitted consistently from plain, Markdown, Djot, and HTML output, while default-on
//! layers stay included.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

const FORMATS: [OutputFormat; 4] = [
    OutputFormat::Plain,
    OutputFormat::Markdown,
    OutputFormat::Djot,
    OutputFormat::Html,
];

fn layered_pdf(config: &str) -> Vec<u8> {
    let content = "/OC /C0 BDC BT /F1 12 Tf 72 770 Td (h00) Tj ET EMC\n\
                   /OC /C1 BDC BT /F1 12 Tf 72 740 Td (h01) Tj ET EMC\n\
                   BT /F1 12 Tf 72 40 Td (control) Tj ET";
    let objects = [
        format!(
            "<< /Type /Catalog /Pages 2 0 R \
             /OCProperties << /OCGs [6 0 R 7 0 R] /D << {config} >> >> >>"
        ),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /Properties << /C0 6 0 R /C1 7 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /OCG /Name (HiddenLayer) >>".to_string(),
        "<< /Type /OCG /Name (ShownLayer) >>".to_string(),
    ];

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \r\n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \r\n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

fn extract(pdf: &[u8], output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    };
    let result = extract_bytes_document_blocking(pdf, "application/pdf", &config).expect("layered PDF must extract");
    result.content
}

#[test]
fn default_off_ocg_layer_is_omitted_and_default_on_layer_is_kept_in_every_content_format() {
    let pdf = layered_pdf("/OFF [6 0 R]");
    for output_format in FORMATS {
        let content = extract(&pdf, output_format.clone());
        assert!(
            content.contains("control"),
            "control text missing for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("h01"),
            "default-on OCG layer text missing for {output_format:?}: {content:?}"
        );
        assert!(
            !content.contains("h00"),
            "default-off OCG layer text leaked for {output_format:?}: {content:?}"
        );
    }
}

#[test]
fn default_on_ocg_layers_are_kept_in_every_content_format() {
    let pdf = layered_pdf("");
    for output_format in FORMATS {
        let content = extract(&pdf, output_format.clone());
        assert!(
            content.contains("h00") && content.contains("h01") && content.contains("control"),
            "default-on OCG layer text missing for {output_format:?}: {content:?}"
        );
    }
}

#[test]
fn base_state_off_keeps_only_layers_in_the_on_list_in_every_content_format() {
    let pdf = layered_pdf("/BaseState /OFF /ON [6 0 R]");
    for output_format in FORMATS {
        let content = extract(&pdf, output_format.clone());
        assert!(
            content.contains("control"),
            "control text missing for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("h00"),
            "layer listed in /D/ON missing for {output_format:?}: {content:?}"
        );
        assert!(
            !content.contains("h01"),
            "layer off by BaseState /OFF leaked for {output_format:?}: {content:?}"
        );
    }
}

//! Issue #4998: a filled text field with annotation flag `/F 1` (Invisible) must still show
//! its value in Markdown and plain output; Invisible applies only to unknown annotation types.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;
use xberg::core::config::OutputFormat;

fn stream(body: &str, head: &str) -> String {
    format!("<< {head} /Length {} >>\nstream\n{body}\nendstream", body.len())
}

fn widget_pdf() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R] >> >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Annots [6 0 R] /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        stream("BT /F1 12 Tf 72 740 Td (BODYTEXT on the page) Tj ET", ""),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (field) /V (FIELDVALUE) /Rect [72 600 300 620] \
         /P 3 0 R /F 1 /AP << /N 7 0 R >> >>"
            .to_string(),
        stream(
            "BT /F1 12 Tf 4 6 Td (FIELDVALUE) Tj ET",
            "/Type /XObject /Subtype /Form /BBox [0 0 228 20] /Resources << /Font << /F1 5 0 R >> >>",
        ),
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

fn extract(pdf: &[u8], output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ocr_mode: xberg::OcrMode::Disabled,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("invisible widget PDF must extract")
        .content
}

#[test]
fn invisible_widget_value_is_present_in_markdown_and_plain() {
    let pdf = widget_pdf();
    for output_format in [OutputFormat::Markdown, OutputFormat::Plain] {
        let content = extract(&pdf, output_format.clone());
        assert!(
            content.contains("BODYTEXT on the page"),
            "body text missing for {output_format:?}: {content:?}"
        );
        assert!(
            content.contains("FIELDVALUE"),
            "Invisible-flag field value missing for {output_format:?}: {content:?}"
        );
    }
}

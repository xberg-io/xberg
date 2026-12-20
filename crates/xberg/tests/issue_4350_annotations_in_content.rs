//! Issue #4350: `PdfConfig::annotations_in_content = false` keeps PDF annotations in
//! `annotations` without appending a list of them to `content`.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{OutputFormat, PdfConfig};
use xberg::{ExtractedDocument, ExtractionConfig};

const LINK: &str = "https://example.org/apply";

fn make_link_pdf() -> Vec<u8> {
    let content = "BT /F1 12 Tf 72 700 Td (Apply online at the town portal.) Tj ET";
    let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
    let annotation = format!("<< /Type /Annot /Subtype /Link /Rect [72 695 300 715] /A << /S /URI /URI ({LINK}) >> >>");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 6 0 R >> >> /Annots [5 0 R] >>",
        &stream,
        &annotation,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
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

fn extract(output_format: OutputFormat, pdf_options: PdfConfig) -> ExtractedDocument {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        pdf_options: Some(pdf_options),
        ..Default::default()
    };
    extract_bytes_document_blocking(&make_link_pdf(), "application/pdf", &config).expect("link PDF must extract")
}

fn formats() -> [OutputFormat; 5] {
    [
        OutputFormat::Plain,
        OutputFormat::Markdown,
        OutputFormat::Djot,
        OutputFormat::Html,
        OutputFormat::Json,
    ]
}

#[test]
fn annotations_are_appended_to_content_by_default() {
    for format in formats() {
        let result = extract(
            format.clone(),
            PdfConfig {
                extract_annotations: true,
                ..Default::default()
            },
        );
        assert!(result.content.contains(LINK), "{format:?}: {:?}", result.content);
    }
}

#[test]
fn annotations_in_content_false_keeps_them_in_the_structured_field_only() {
    for format in formats() {
        let result = extract(
            format.clone(),
            PdfConfig {
                extract_annotations: true,
                annotations_in_content: false,
                ..Default::default()
            },
        );
        let without = extract(format.clone(), PdfConfig::default());

        assert_eq!(result.content, without.content, "{format:?}");
        assert!(
            result.content.contains("town portal"),
            "{format:?}: {:?}",
            result.content
        );
        let annotations = result.annotations.expect("annotations must still be returned");
        assert_eq!(annotations.len(), 1, "{format:?}: {annotations:?}");
        assert_eq!(annotations[0].content.as_deref(), Some(LINK), "{format:?}");
    }
}

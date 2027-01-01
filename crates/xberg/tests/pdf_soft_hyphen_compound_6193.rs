//! Issue #6193: byte 0xAD of WinAnsiEncoding draws a visible hyphen and decodes to U+00AD. A
//! compound that wraps at one must keep its hyphen, and a word split by one must still be joined.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OcrMode, OutputFormat};

/// The page's lines; `@` stands for the line-end hyphen byte under test.
const LINES: [&str; 7] = [
    "The council approved a long@",
    "term plan for the harbor in May.",
    "Each self-insured owner pays the",
    "same share of the cost, and a self@",
    "insured tenant pays nothing at all.",
    "The office that adminis@",
    "tered the old fund will close soon.",
];

/// A one-page PDF built from original text and a standard font, with `hyphen` at each `@`.
fn wrapped_pdf(hyphen: u8) -> Vec<u8> {
    let mut content = b"BT /F1 12 Tf 72 700 Td 15 TL\n".to_vec();
    for line in LINES {
        content.push(b'(');
        content.extend(line.bytes().map(|byte| if byte == b'@' { hyphen } else { byte }));
        content.extend_from_slice(b") Tj T*\n");
    }
    content.extend_from_slice(b"ET");

    let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    stream.extend_from_slice(&content);
    stream.extend_from_slice(b"\nendstream");
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        stream,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
    ];

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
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

fn extract(hyphen: u8, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        ocr_mode: OcrMode::Disabled,
        use_cache: false,
        output_format,
        ..Default::default()
    };
    extract_bytes_document_blocking(&wrapped_pdf(hyphen), "application/pdf", &config)
        .expect("the synthetic PDF must extract")
        .content
}

#[test]
fn plain_text_keeps_compound_hyphens_at_soft_and_hard_wraps() {
    for hyphen in [0xAD, b'-'] {
        assert_eq!(
            extract(hyphen, OutputFormat::Plain).trim(),
            "The council approved a long-term plan for the harbor in May.\n\
             Each self-insured owner pays the\n\
             same share of the cost, and a self-insured tenant pays nothing at all.\n\
             The office that administered the old fund will close soon.",
            "line-end byte {hyphen:#04x}"
        );
    }
}

#[test]
fn markdown_keeps_compound_hyphens_at_soft_and_hard_wraps() {
    for hyphen in [0xAD, b'-'] {
        let markdown = extract(hyphen, OutputFormat::Markdown);
        for expected in ["a long-term plan", "a self-insured tenant", "that administered the"] {
            assert!(
                markdown.contains(expected),
                "line-end byte {hyphen:#04x} lost {expected:?}:\n{markdown}"
            );
        }
    }
}

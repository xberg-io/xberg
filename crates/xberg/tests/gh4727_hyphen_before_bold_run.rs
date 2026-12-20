//! Issue #4727: a hyphen before a bold run on the same visual line is text-layer content.
//! The line joiner must keep it and must not turn the style change into a wrapped-word weld.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::core::config::{ExtractionConfig, OutputFormat};

type Line = (f32, f32, &'static [(&'static str, &'static str)]);

const LINES: [Line; 4] = [
    (72.0, 700.0, &[("F1", "Toggle show children: Alt-c")]),
    (72.0, 680.0, &[("F1", "Hoist: Alt-h")]),
    (
        72.0,
        660.0,
        &[("F1", "Apply counterfactual changes: Alt-"), ("F2", "return")],
    ),
    (72.0, 640.0, &[("F1", "Enter text: Control-bar")]),
];

/// The issue's four-line reproducer: the third line holds `Alt-` in Helvetica and
/// `return` in Helvetica-Bold on one baseline.
fn probe_pdf() -> Vec<u8> {
    let mut content = String::from("BT\n/F1 12 Tf\n");
    for (x, y, runs) in LINES {
        content.push_str(&format!("1 0 0 1 {x} {y} Tm\n"));
        for (font, text) in runs {
            content.push_str(&format!("/{font} 12 Tf ({text}) Tj\n"));
        }
    }
    content.push_str("ET");

    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R /F2 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_string(),
    ];

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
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

fn extract(output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        output_format,
        use_cache: false,
        ..ExtractionConfig::default()
    };
    extract_bytes_document_blocking(&probe_pdf(), "application/pdf", &config)
        .expect("the probe PDF must extract")
        .content
}

/// The plain text of the line is `Apply counterfactual changes: Alt-return`; each output
/// carries the hyphen and the bold run around `return` without welding it into `Altreturn`.
#[test]
fn hyphen_and_bold_run_survive_every_text_output() {
    for (name, format, expected) in [
        (
            "markdown",
            OutputFormat::Markdown,
            "Apply counterfactual changes: Alt-**return**",
        ),
        ("djot", OutputFormat::Djot, "Apply counterfactual changes: Alt-*return*"),
        (
            "html",
            OutputFormat::Html,
            "Apply counterfactual changes: Alt-<strong>return</strong>",
        ),
        ("json", OutputFormat::Json, "Apply counterfactual changes: Alt-return"),
        ("plain", OutputFormat::Plain, "Apply counterfactual changes: Alt-return"),
    ] {
        let content = extract(format);
        assert!(
            content.contains(expected),
            "{name} lost the hyphen or the bold run:\n{content}"
        );
        assert!(
            !content.contains("Altreturn") && !content.contains("Alt-\n\n"),
            "{name} welded the hyphen or split Alt- from return:\n{content}"
        );
    }
    let markdown = extract(OutputFormat::Markdown);
    assert!(
        markdown.contains("Alt-**return**\n\nEnter text: Control-bar"),
        "the paragraph break after the shortcut line must stay:\n{markdown}"
    );
}

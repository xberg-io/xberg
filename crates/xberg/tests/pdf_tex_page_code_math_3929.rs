//! Issue #3929: a page TeX set without a math font holds no formula, so its code and
//! code-like prose are not written as `$...$` inline math. The text sits inside a Form XObject,
//! as on a `pdfpages` handout, whose spans name the form's font alias rather than its
//! `/BaseFont`.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const LINES: [&str; 3] = [
    "Mostly n=32 or n=64 in today's world",
    "int x = 512; int y = 200; int z = x+y;",
    "void myfunction(int x) { x=x+1; }",
];

/// One A4 page that draws one Form XObject; the form sets `LINES` in `base_font`.
fn form_page_pdf(base_font: &str) -> Vec<u8> {
    let form_stream: String = LINES
        .iter()
        .enumerate()
        .map(|(index, line)| format!("BT /F18 11 Tf 1 0 0 1 72 {} Tm ({line}) Tj ET\n", 700 - 40 * index))
        .collect();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R \
         /Resources << /XObject << /Im1 5 0 R >> >> >>"
            .to_string(),
        stream("", "q /Im1 Do Q\n"),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 595 842] /Resources << /Font << /F18 6 0 R >> >>",
            &form_stream,
        ),
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /{base_font} >>"),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in &offsets {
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

fn stream(dict: &str, content: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{content}endstream", content.len())
}

fn markdown(base_font: &str) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&form_page_pdf(base_font), "application/pdf", &config)
        .expect("the fixture must extract")
        .content
}

#[test]
fn a_tex_page_without_a_math_font_writes_no_inline_math() {
    let markdown = markdown("NKMUHG+CMR10");
    assert_eq!(markdown.matches('$').count(), 0, "{markdown}");
    for line in LINES {
        assert!(markdown.contains(line), "missing {line:?} in {markdown}");
    }
}

#[test]
fn a_page_without_tex_fonts_still_reads_inline_math() {
    let markdown = markdown("Helvetica");
    assert!(markdown.contains("$n=32$"), "{markdown}");
}

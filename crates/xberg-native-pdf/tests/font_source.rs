//! The system font database is process-wide state, so this test has a binary to itself.

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{FontSource, RenderOptions, render_page, system_fontdb_initialized};

/// One page of text set in Helvetica, which the file does not embed.
fn non_embedded_helvetica_pdf() -> Vec<u8> {
    let content = "BT /F1 48 Tf 10 30 Td (Hello) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];

    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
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

fn dark_pixels(doc: &PdfDocument, font_source: FontSource) -> usize {
    let mut options = RenderOptions::with_dpi(72).as_raw();
    options.font_source = font_source;
    let image = render_page(doc, 0, &options).expect("page renders");
    image
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[0] < 128)
        .count()
}

#[test]
fn bundled_only_rendering_never_reads_the_system_fonts() {
    let doc = PdfDocument::from_bytes(non_embedded_helvetica_pdf()).expect("valid PDF");

    assert!(
        dark_pixels(&doc, FontSource::BundledOnly) > 0,
        "the text must be painted"
    );
    assert!(!system_fontdb_initialized());

    dark_pixels(&doc, FontSource::default());
    assert!(system_fontdb_initialized());
}

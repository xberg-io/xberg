//! The CMSY `V` that a native page captured is found in its paragraph by its segment key. Every other
//! segment of the paragraph shares the line but not the key, so a lookup that matched any segment
//! would find several owners and leave the volume limit unannotated.

#![cfg(all(feature = "pdf", feature = "formula-recognition", feature = "tokio-runtime"))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

fn pdf(content: &str) -> Vec<u8> {
    let cmap = "1 begincodespacerange <00> <FF> endcodespacerange \
                3 beginbfchar <01> <03C8> <02> <2192> <03> <221E> endbfchar";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 800] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R /F2 6 0 R /F3 7 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /ABCDEF+CMSY10 /FirstChar 86 /LastChar 86 /Widths [700] >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 1 /LastChar 3 /Widths [600 600 600] \
            /ToUnicode 8 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
    ];
    let mut bytes = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = bytes.len();
    bytes.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in offsets {
        bytes.push_str(&format!("{offset:010} 00000 n \n"));
    }
    bytes.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    bytes.into_bytes()
}

fn markdown(content: &str) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf(content), "application/pdf", &config)
        .expect("the fixture must extract")
        .content
}

/// One text object per piece, each at the right edge of the one before it: the `m` sits 3pt below its
/// base at two thirds of its size, as a subscript does.
const VOLUME_LIMIT: &str = "BT /F2 12 Tf 72 700 Td (We have ) Tj /F1 12 Tf (V) Tj /F2 12 Tf (\\() Tj \
    /F3 12 Tf (\\001) Tj /F2 12 Tf [-555 (\\))] TJ /F3 12 Tf (\\002) Tj /F2 12 Tf (+) Tj \
    /F3 12 Tf (\\003) Tj /F2 12 Tf (.) Tj ET\n\
    BT /F2 8 Tf 1 0 0 1 139.62 697 Tm (m) Tj ET\n";

#[test]
fn a_cmsy_v_with_a_subscripted_psi_limit_reads_as_the_volume_limit() {
    assert_eq!(
        markdown(VOLUME_LIMIT),
        "We have ${\\mathcal{V}}(\\psi_m)\\rightarrow +\\infty$.\n"
    );
}

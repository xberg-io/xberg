//! #4256: ligature-space repair must only weld spaces the extractor inferred from glyph
//! positioning, never encoded U+0020 word boundaries in a short document.

#![cfg(all(feature = "pdf", feature = "tokio-runtime"))]

use xberg::core::config::ExtractInput;
use xberg::{ExtractionConfig, OutputFormat, extract};

/// One page with the given content-stream text operators and a standard Helvetica font.
fn single_page_pdf(operators: &str) -> Vec<u8> {
    let content = format!("BT\n/F1 12 Tf\n{operators}\nET\n");
    let objects: [String; 5] = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];

    let mut bytes: Vec<u8> = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref_offset = bytes.len();
    let size = objects.len() + 1;
    bytes.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in &offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes(),
    );
    bytes
}

async fn extract_text(operators: &str) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    let batch = extract(
        ExtractInput::from_bytes(single_page_pdf(operators), "application/pdf", None),
        &config,
    )
    .await
    .expect("extraction succeeds");
    batch.results[0]
        .content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[tokio::test]
async fn encoded_space_between_f_and_an_i_word_is_not_welded() {
    let text = extract_text("72 700 Td (relief for the victims) Tj").await;
    assert_eq!(text, "relief for the victims");
}

#[tokio::test]
async fn inferred_glyph_gap_space_in_spanish_still_welds() {
    // The TJ offset inserts an inferred space between "of" and "icina"; the text is Spanish,
    // so the #4568 stopword rule permits the decomposed-fi weld.
    let text = extract_text("72 700 Td [(la of) -600 (icina del oficial)] TJ").await;
    assert_eq!(text, "la oficina del oficial");
}

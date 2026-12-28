//! Regression for #4866: an Identity-V column near the left page edge must reach the extracted
//! text instead of being dropped as off-page and replaced by OCR noise.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OcrMode, OutputFormat};

const GREEK: &str = "αβγδεζηθικ";

fn build_pdf(x: f32) -> Vec<u8> {
    let codes: String = (0..10).map(|i| format!("{:04X}", 0x41 + i)).collect();
    let content = format!("BT /F1 20 Tf {x} 620 Td <{codes}> Tj ET\n");
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        1 begincodespacerange <0000> <FFFF> endcodespacerange \
        1 beginbfrange <0041> <0054> <03B1> endbfrange endcmap end end";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 6 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Vert /Encoding /Identity-V \
         /DescendantFonts [7 0 R] /ToUnicode 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vert /DW 600 \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
    ];
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let start = data.len();
    data.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

#[test]
fn vertical_column_near_the_left_edge_extracts_in_the_full_pipeline() {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr_mode: OcrMode::Disabled,
        ..Default::default()
    };
    for x in [100.0, 330.0] {
        let result = extract_bytes_document_blocking(&build_pdf(x), "application/pdf", &config)
            .unwrap_or_else(|error| panic!("extract column at x={x}: {error}"));
        assert_eq!(result.content.trim(), GREEK, "column at x={x}");
    }
}

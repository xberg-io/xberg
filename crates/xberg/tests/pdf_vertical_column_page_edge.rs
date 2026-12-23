//! Regression for #4908: a vertical-writing column that runs past the page bottom (or ends inside
//! the bottom margin) must keep its text. Its span box starts at the lower end of the column, so
//! testing that edge as if it were a horizontal baseline dropped the whole column.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OcrMode, OutputFormat};

const GREEK: &str = "αβγδεζηθικ";

fn build_pdf(start_y: f32) -> Vec<u8> {
    let codes: String = (0..10).map(|i| format!("{:04X}", 0x41 + i)).collect();
    // Ten 20 pt glyphs advance 200 pt down from the start point.
    let content = format!("BT /F1 20 Tf 300 {start_y} Td <{codes}> Tj ET\n");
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

fn extract_with_format(start_y: f32, bottom_margin_fraction: Option<f32>, output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ocr_mode: OcrMode::Disabled,
        pdf_options: Some(xberg::PdfConfig {
            bottom_margin_fraction,
            ..Default::default()
        }),
        ..Default::default()
    };
    extract_bytes_document_blocking(&build_pdf(start_y), "application/pdf", &config)
        .unwrap_or_else(|error| panic!("extract vertical column at start y={start_y}: {error}"))
        .content
        .trim()
        .to_owned()
}

fn extract(start_y: f32, bottom_margin_fraction: Option<f32>) -> String {
    extract_with_format(start_y, bottom_margin_fraction, OutputFormat::Plain)
}

#[test]
fn vertical_column_past_page_bottom_is_read() {
    // Ten 20 pt glyphs from y=197 end 3 pt below the page bottom.
    assert_eq!(extract(197.0, None), GREEK, "past-edge.pdf");
}

#[test]
fn vertical_column_ending_inside_bottom_margin_is_read() {
    // Ten 20 pt glyphs from y=201 end 1 pt above the page bottom, inside a 0.06 bottom margin.
    assert_eq!(extract(201.0, Some(0.06)), GREEK, "footer.pdf");

    // The same column also survives when it starts past the edge under a configured margin.
    assert_eq!(extract(197.0, Some(0.06)), GREEK, "past-edge.pdf with bottom margin");
}

#[test]
fn vertical_column_with_bottom_margin_survives_markdown_output() {
    assert_eq!(extract_with_format(197.0, None, OutputFormat::Markdown), GREEK);
    assert_eq!(extract_with_format(201.0, Some(0.06), OutputFormat::Markdown), GREEK);
}

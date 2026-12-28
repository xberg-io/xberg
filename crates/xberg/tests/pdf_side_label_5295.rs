#![cfg(feature = "pdf")]

mod helpers;

use xberg::{ExtractionConfig, OutputFormat};

fn side_label_pdf(last: &str, with_label: bool) -> Vec<u8> {
    let rows = [
        ["Family name", "Start time", "Finish time", "Pay"],
        ["Lindqvist", "6:00", "14:00", "21.0"],
        ["Okafor", "8:07", "15:11", "22.1"],
        [last, "", "", "43.1"],
    ];
    let xs = [78, 218, 318, 418, 518];
    let mut ops = vec![
        "0.5 w".to_string(),
        "BT /F1 10 Tf 78 740 Td (The harbour list for this week is below.) Tj ET".to_string(),
    ];
    for y in [700, 620, 680, 660, 640] {
        let (left, right) = if y >= 680 { (78, 518) } else { (50, 518) };
        ops.push(format!("{left} {y} m {right} {y} l S"));
    }
    for x in [50, 78, 218, 318, 418, 518] {
        ops.push(format!("{x} 620 m {x} 700 l S"));
    }
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            ops.push(format!("BT /F1 10 Tf {} {} Td ({cell}) Tj ET", xs[c] + 6, 686 - 20 * r));
        }
    }
    if with_label {
        ops.push("BT /F1 10 Tf 0 1 -1 0 68 635 Tm (Early crew) Tj ET".to_string());
    }
    let stream = ops.join("\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let start = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn a_turned_label_beside_a_table_whose_words_stand_in_a_cell_stays() {
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Markdown,
        ..Default::default()
    };
    let with_label =
        helpers::extract_bytes_document_blocking(&side_label_pdf("Early crew total", true), "application/pdf", &config)
            .expect("extract");
    assert!(
        with_label.content.contains("| Early crew total |"),
        "{}",
        with_label.content
    );
    assert!(
        with_label.content.contains("| Early crew |"),
        "the turned label must stay as its own table cell: {}",
        with_label.content
    );
    let without_label = helpers::extract_bytes_document_blocking(
        &side_label_pdf("Early crew total", false),
        "application/pdf",
        &config,
    )
    .expect("extract");
    assert!(
        without_label.content.contains("| Early crew total |"),
        "{}",
        without_label.content
    );
    assert!(
        !without_label.content.contains("| Early crew |"),
        "the page without the label must not hold its cell: {}",
        without_label.content
    );
}

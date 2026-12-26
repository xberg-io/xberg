//! A line that repeats on a page stays when a table elsewhere on that page holds the same words
//! (#5101).
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const PDF_MIME: &str = "application/pdf";
const PHRASE: &str = "number of partitions";

fn text(x: u32, y: u32, words: &str) -> String {
    format!("BT /F1 10 Tf {x} {y} Td ({words}) Tj ET\n")
}

/// A ruled table of four rows with `cell` in its header, then `body`.
fn page(cell: &str, body: &str) -> String {
    let rows = [
        ["method", cell, "rate"],
        ["radix", "1024", "3.1"],
        ["hash", "2048", "2.7"],
        ["range", "4096", "1.9"],
    ];
    let edges = [72, 190, 360, 450];
    let mut content = String::new();
    for index in 0..=rows.len() {
        let y = 740 - 20 * index;
        content.push_str(&format!("72 {y} m 450 {y} l S\n"));
    }
    for edge in edges {
        content.push_str(&format!("{edge} 740 m {edge} 660 l S\n"));
    }
    for (row, y) in rows.iter().zip([726, 706, 686, 666]) {
        for (edge, cell) in edges.iter().zip(row) {
            content.push_str(&text(edge + 5, y, cell));
        }
    }
    content.push_str(body);
    content
}

fn two_charts() -> String {
    [
        text(
            72,
            600,
            "The first chart below shows the rate of each method over a range of sizes.",
        ),
        text(72, 560, PHRASE),
        text(
            72,
            500,
            "The second chart repeats the measurement with keys that are twice as wide.",
        ),
        text(72, 460, PHRASE),
        text(
            72,
            400,
            "Both charts use the same axis, so the title under each one is the same.",
        ),
    ]
    .concat()
}

fn extract(content: &str) -> String {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Count 1 /Kids [4 0 R] >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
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

    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&pdf, PDF_MIME, &config)
        .expect("fixture must extract")
        .content
}

#[test]
fn should_print_every_drawn_copy_beside_a_table_that_holds_the_words() {
    let content = extract(&page(PHRASE, &two_charts()));
    assert!(
        content.contains("| method |"),
        "the fixture must read as a table: {content}"
    );
    assert_eq!(content.matches(PHRASE).count(), 3, "{content}");
}

#[test]
fn should_print_every_drawn_copy_beside_a_table_with_other_words() {
    let content = extract(&page("size of the input", &two_charts()));
    assert_eq!(content.matches(PHRASE).count(), 2, "{content}");
}

#[test]
fn should_print_a_line_drawn_twice_in_one_place_once() {
    let body = [text(72, 560, PHRASE), text(72, 560, PHRASE)].concat();
    let content = extract(&page("size of the input", &body));
    assert_eq!(content.matches(PHRASE).count(), 1, "{content}");
}

#[test]
fn should_print_one_copy_in_the_table_and_one_outside_it() {
    // The table prints the copy inside it, once. The copy under it is the text's to print. ~keep
    let content = extract(&page(PHRASE, &text(72, 560, PHRASE)));
    assert!(
        content.contains("| method |"),
        "the fixture must read as a table: {content}"
    );
    assert_eq!(content.matches(PHRASE).count(), 2, "{content}");
}

#[test]
fn should_print_a_table_cell_once() {
    let content = extract(&page(PHRASE, &text(72, 600, "A line under the table.")));
    assert_eq!(content.matches(PHRASE).count(), 1, "{content}");
}

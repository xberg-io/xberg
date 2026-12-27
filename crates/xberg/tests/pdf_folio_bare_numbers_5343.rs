//! No page number prints alone when its running line is removed (#5343).
#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const PDF_MIME: &str = "application/pdf";
const PAGES: usize = 8;
const LINE: &str = "Orchard committee report";

fn text(size: f32, x: f32, y: f32, value: &str) -> String {
    format!("BT /F1 {size} Tf {x} {y} Td ({value}) Tj ET\n")
}

fn mark(size: f32, x: f32, y: f32, value: &str) -> String {
    format!("/Artifact <</O /Layout>> BDC\n{}EMC\n", text(size, x, y, value))
}

fn body(number: usize) -> String {
    (0..12usize)
        .map(|row| {
            text(
                10.0,
                54.0,
                700.0 - 14.0 * row as f32,
                &format!("Line {} of the orchard notes on page {number}.", row + 1),
            )
        })
        .collect()
}

fn build_pdf(pages: &[String], outline_page: Option<usize>) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len()).map(|index| format!("{} 0 R", 4 + 2 * index)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Count {} /Kids [{}] >>", pages.len(), kids.join(" ")),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (index, content) in pages.iter().enumerate() {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
             /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * index
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}endstream", content.len()));
    }
    if let Some(outline_page) = outline_page {
        let root = objects.len() + 1;
        objects[0] = format!("<< /Type /Catalog /Pages 2 0 R /Outlines {root} 0 R >>");
        objects.push(format!(
            "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count 1 >>",
            root + 1,
            root + 1
        ));
        objects.push(format!(
            "<< /Title ({LINE}) /Parent {root} 0 R /Dest [{} 0 R /Fit] >>",
            4 + 2 * (outline_page - 1)
        ));
    }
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
    pdf
}

fn bare_numbers(content: &str) -> Vec<&str> {
    content
        .lines()
        .filter(|line| line.trim().parse::<u32>().is_ok())
        .collect()
}

fn extract(pages: &[String], outline_page: Option<usize>) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&build_pdf(pages, outline_page), PDF_MIME, &config)
        .expect("fixture must extract")
        .content
}

#[test]
fn should_not_print_bare_numbers_from_a_numbered_header_with_an_outline_title() {
    let pages: Vec<String> = (1..=PAGES)
        .map(|number| {
            let header = if number <= 5 {
                format!(
                    "{}{}",
                    mark(14.0, 54.0, 760.0, LINE),
                    mark(14.0, 540.0, 760.0, &number.to_string())
                )
            } else {
                String::new()
            };
            format!("{}{header}", body(number))
        })
        .collect();
    let content = extract(&pages, Some(3));
    assert!(content.contains("Orchard committee report 1"), "{content}");
    assert_eq!(bare_numbers(&content), Vec::<&str>::new(), "{content}");
}

#[test]
fn should_not_print_bare_numbers_from_a_restarting_footer() {
    let pages: Vec<String> = [1, 2, 3, 1, 2, 3, 1, 2]
        .into_iter()
        .enumerate()
        .map(|(index, footer)| {
            format!(
                "{}{}{}",
                body(index + 1),
                mark(10.0, 500.0, 72.0, &format!("Page {footer}")),
                mark(9.5, 72.0, 72.0, LINE)
            )
        })
        .collect();
    let content = extract(&pages, None);
    assert!(content.contains("Orchard committee report Page 1"), "{content}");
    assert_eq!(content.matches("Page ").count(), 1, "{content}");
    assert_eq!(bare_numbers(&content), Vec::<&str>::new(), "{content}");
    assert!(
        !content.lines().any(|line| line.trim().starts_with("Page ")),
        "no page counter prints on its own: {content}"
    );
}

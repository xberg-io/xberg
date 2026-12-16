//! Issue #4349: `form_fields[].page` must name the page of the field's widget, from the page whose
//! `/Annots` holds the widget, otherwise from `/P`.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;

use xberg::ExtractionConfig;

/// Assemble a PDF from object bodies numbered from 1. Object 1 is the catalog.
fn assemble_pdf(objects: &[&str]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \r\n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \r\n").as_bytes());
    }
    pdf.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    pdf
}

fn widget(extra: &str, y: u32) -> String {
    format!(
        "<< /Type /Annot /Subtype /Widget /FT /Tx {extra} /Rect [200 {y} 450 {}] >>",
        y + 20
    )
}

/// Three pages. Object 3 is page 1, object 4 is page 2, object 5 is page 3.
fn make_form_pdf() -> Vec<u8> {
    let with_p = widget("/T (with_p) /P 4 0 R", 650);
    let without_p = widget("/T (without_p)", 700);
    // The page whose `/Annots` holds the widget wins over a `/P` naming another page.
    let annots_over_p = widget("/T (annots_over_p) /P 5 0 R", 600);
    // `/P` that names no page is ignored.
    let stale_p = widget("/T (stale_p) /P 2 0 R", 550);
    let unplaced = widget("/T (unplaced)", 500);
    // No page's `/Annots` holds it, so `/P` places it.
    let p_only = widget("/T (p_only) /P 5 0 R", 450);
    let kid_page_1 = "<< /Type /Annot /Subtype /Widget /Parent 11 0 R /Rect [20 700 40 720] >>";
    let kid_page_2 = "<< /Type /Annot /Subtype /Widget /Parent 11 0 R /Rect [20 650 40 670] >>";
    let same_kid = "<< /Type /Annot /Subtype /Widget /Parent 14 0 R /Rect [20 600 40 620] >>";

    assemble_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [6 0 R 7 0 R 8 0 R 9 0 R 10 0 R 11 0 R 14 0 R 17 0 R 18 0 R 21 0 R 25 0 R] >> >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [12 0 R 23 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
         /Annots [6 0 R 7 0 R 8 0 R 9 0 R 13 0 R 15 0 R 16 0 R 19 0 R 24 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Annots [25 0 R] >>",
        &with_p,
        &without_p,
        &annots_over_p,
        &stale_p,
        &unplaced,
        "<< /FT /Tx /T (across_pages) /Kids [12 0 R 13 0 R] >>",
        kid_page_1,
        kid_page_2,
        "<< /FT /Tx /T (one_page) /P 4 0 R /Kids [15 0 R 16 0 R] >>",
        same_kid,
        same_kid,
        &p_only,
        // A field with one placed widget and one on no page has no page.
        "<< /FT /Tx /T (half_placed) /Kids [19 0 R 20 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 18 0 R /Rect [20 500 40 520] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 18 0 R /Rect [20 450 40 470] >>",
        // Two fields that list each other as kids, with widgets on pages 1 and 2: a page read
        // before the cycle closes must not stick.
        "<< /FT /Tx /T (cycle_a) /Kids [22 0 R 23 0 R] >>",
        "<< /FT /Tx /T (cycle_b) /Parent 21 0 R /Kids [21 0 R 24 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 21 0 R /Rect [20 400 40 420] >>",
        "<< /Type /Annot /Subtype /Widget /Parent 22 0 R /Rect [20 350 40 370] >>",
        // An empty `/Kids` leaves the widget's own placement to decide.
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (empty_kids) /Kids [] /Rect [20 300 40 320] >>",
    ])
}

/// `(full_name, page)` of every field, sorted.
fn field_pages(pdf: &[u8]) -> Vec<(String, Option<u32>)> {
    let result = extract_bytes_document_blocking(pdf, "application/pdf", &ExtractionConfig::default())
        .expect("form PDF must extract");
    let mut pages: Vec<_> = result
        .form_fields
        .iter()
        .map(|field| (field.full_name.clone(), field.page))
        .collect();
    pages.sort();
    pages
}

#[test]
fn form_fields_report_the_page_of_their_widget() {
    let expected: Vec<(String, Option<u32>)> = [
        // The parent of two widgets on different pages has no single page.
        ("across_pages", None),
        ("across_pages", Some(1)),
        ("across_pages", Some(2)),
        ("annots_over_p", Some(2)),
        ("cycle_a", None),
        ("cycle_a", Some(1)),
        ("cycle_a.cycle_b", None),
        ("cycle_a.cycle_b", Some(2)),
        ("empty_kids", Some(3)),
        ("half_placed", None),
        ("half_placed", None),
        ("half_placed", Some(2)),
        ("one_page", None),
        ("one_page", Some(2)),
        ("one_page", Some(2)),
        ("p_only", Some(3)),
        ("stale_p", Some(2)),
        ("unplaced", None),
        ("with_p", Some(2)),
        ("without_p", Some(2)),
    ]
    .into_iter()
    .map(|(name, page)| (name.to_string(), page))
    .collect();

    assert_eq!(field_pages(&make_form_pdf()), expected);
}

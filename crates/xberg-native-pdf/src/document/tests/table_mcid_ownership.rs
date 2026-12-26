use super::super::PdfDocument;
use super::pdf_fixtures::build_catalog_test_pdf;

/// A heading above a ruled 3x3 table, all of it in one marked-content sequence with MCID 0, as a
/// producer that numbers per block writes it.
fn heading_and_table_in_one_sequence() -> Vec<u8> {
    let rules = "10 10 m 160 10 l S 10 30 m 160 30 l S 10 50 m 160 50 l S 10 70 m 160 70 l S\n\
                 10 10 m 10 70 l S 60 10 m 60 70 l S 110 10 m 110 70 l S 160 10 m 160 70 l S\n";
    let stream = format!(
        "{rules}/P << /MCID 0 >> BDC BT /F1 8 Tf 1 0 0 1 15 85 Tm (Heading) Tj \
         1 0 0 1 15 55 Tm (Metric) Tj 1 0 0 1 65 55 Tm (Value) Tj 1 0 0 1 115 55 Tm (Unit) Tj \
         1 0 0 1 15 35 Tm (Latency) Tj 1 0 0 1 65 35 Tm (12.5) Tj 1 0 0 1 115 35 Tm (ms) Tj \
         1 0 0 1 15 15 Tm (Duration) Tj 1 0 0 1 65 15 Tm (10) Tj 1 0 0 1 115 15 Tm (ms) Tj ET EMC\n"
    );
    let content = format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len());
    build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] \
                   /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
            ),
            (4, b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>"),
            (5, content.as_bytes()),
        ],
    )
}

#[test]
fn text_outside_a_table_is_kept_when_it_shares_the_mcid_of_a_cell() {
    let document = PdfDocument::from_bytes(heading_and_table_in_one_sequence()).expect("open the page");
    let tables = document.extract_tables(0).expect("extract the ruled table");
    assert!(
        tables
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| &row.cells)
            .any(|cell| cell.mcids.contains(&0)),
        "the fixture's table holds MCID 0"
    );

    let text = document.extract_text(0).expect("extract the page text");

    assert_eq!(text.matches("Heading").count(), 1, "{text:?}");
    assert_eq!(text.matches("Latency").count(), 1, "{text:?}");
}

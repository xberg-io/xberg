//! A tagged table with a double-width cell keeps the columns its `/ColSpan` declares (#5116).
//! ISO 32000-1:2008 §14.8.5.7. The PDF is hand-built.

use xberg_native_pdf::PdfDocument;

/// A header of four cells over rows of three, whose last cell covers two columns. `span` is the
/// `/A` entry of each of those cells.
fn spanned_table_pdf(span: &str) -> Vec<u8> {
    const ROWS: [&[&str]; 4] = [
        &["Code", "Price", "Unit", "Received"],
        &["k20", "200", "2000"],
        &["k21", "202", "bracket"],
        &["k22", "204", "2400"],
    ];
    const COLUMN_X: [u32; 4] = [72, 152, 232, 328];

    let mut content = String::from("BT /F1 12 Tf\n");
    // Objects 1 to 6 are the catalog, page tree, page, contents, font and structure root. ~keep
    let table_id = 7;
    let first_row_id = table_id + 1;
    let mut next_cell_id = first_row_id + ROWS.len();
    let mut rows = Vec::new();
    let mut cells = Vec::new();
    let mut mcid = 0;
    for (row_index, words) in ROWS.iter().enumerate() {
        let mut kids = Vec::new();
        for (column, word) in words.iter().enumerate() {
            let (x, y) = (COLUMN_X[column], 700 - 18 * row_index);
            content.push_str(&format!(
                "/TD <</MCID {mcid}>> BDC 1 0 0 1 {x} {y} Tm ({word}) Tj EMC\n"
            ));
            let (role, attributes) = match (row_index, column) {
                (0, _) => ("TH", ""),
                (_, 2) => ("TD", span),
                _ => ("TD", ""),
            };
            let row_id = first_row_id + row_index;
            cells.push(format!(
                "<< /Type /StructElem /S /{role} /P {row_id} 0 R /Pg 3 0 R /K {mcid} {attributes} >>"
            ));
            kids.push(format!("{next_cell_id} 0 R"));
            next_cell_id += 1;
            mcid += 1;
        }
        rows.push(format!(
            "<< /Type /StructElem /S /TR /P {table_id} 0 R /K [{}] >>",
            kids.join(" ")
        ));
    }
    content.push_str("ET\n");

    let row_ids: Vec<String> = (0..ROWS.len())
        .map(|row| format!("{} 0 R", first_row_id + row))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 6 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> \
         /Contents 4 0 R /StructParents 0 >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /StructTreeRoot /K [7 0 R] >>".to_string(),
        format!("<< /Type /StructElem /S /Table /P 6 0 R /K [{}] >>", row_ids.join(" ")),
    ];
    objects.append(&mut rows);
    objects.append(&mut cells);

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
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

/// The text and column span of every cell of the page's only tagged table.
fn tagged_cells(pdf: Vec<u8>) -> (usize, Vec<Vec<(String, u32)>>) {
    let document = PdfDocument::from_bytes(pdf).unwrap();
    let mut tables = document.extract_tagged_tables(0).unwrap();
    assert_eq!(tables.len(), 1);
    let table = tables.remove(0);
    let cells = table
        .rows
        .into_iter()
        .map(|row| row.cells.into_iter().map(|cell| (cell.text, cell.colspan)).collect())
        .collect();
    (table.col_count, cells)
}

#[test]
fn a_double_width_cell_covers_the_two_columns_it_declares() {
    let expected: Vec<Vec<(String, u32)>> = [
        &[("Code", 1), ("Price", 1), ("Unit", 1), ("Received", 1)][..],
        &[("k20", 1), ("200", 1), ("2000", 2)],
        &[("k21", 1), ("202", 1), ("bracket", 2)],
        &[("k22", 1), ("204", 1), ("2400", 2)],
    ]
    .iter()
    .map(|row| row.iter().map(|&(text, span)| (text.to_string(), span)).collect())
    .collect();

    for span in [
        "/A << /O /Table /ColSpan 2 >>",
        "/A [<< /O /Layout /ColSpan 9 >> << /O /Table /ColSpan 2 >> 0]",
    ] {
        assert_eq!(tagged_cells(spanned_table_pdf(span)), (4, expected.clone()), "{span}");
    }
}

/// An `/A` array is read only so far: a span that stands after 64 other entries is not followed.
#[test]
fn a_span_far_down_an_attribute_array_is_not_read() {
    let span = format!("/A [{}<< /O /Table /ColSpan 2 >>]", "0 ".repeat(64));
    let document = PdfDocument::from_bytes(spanned_table_pdf(&span)).unwrap();
    assert!(document.extract_tagged_tables(0).unwrap().is_empty());
}

/// Spans that do not fill one rectangle leave the rows as before, so the short rows keep the
/// table out.
#[test]
fn spans_that_do_not_fill_the_grid_are_not_followed() {
    for span in [
        "/A << /O /Table /ColSpan 3 >>",
        "/A << /O /Table /ColSpan 2000000000 >>",
    ] {
        let document = PdfDocument::from_bytes(spanned_table_pdf(span)).unwrap();
        assert!(document.extract_tagged_tables(0).unwrap().is_empty(), "{span}");
    }
}

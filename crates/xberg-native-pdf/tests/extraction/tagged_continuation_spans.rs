//! A tagged table continues on a page without its header, so no cell there starts in the second
//! half of a double-width column. The longest row on the first page proves the column count
//! (#5103). The PDF is hand-built.

use xberg_native_pdf::PdfDocument;

/// A cell: its word, the x it is drawn at, and its `/A` entry.
type Cell = (&'static str, f32, &'static str);

const DOUBLE: &str = "/A << /O /Table /ColSpan 2 >>";
/// The x that right-aligns four digits in Helvetica 12 with the right edge of `Received`.
const RIGHT: f32 = 399.33;

fn row(code: &'static str, price: &'static str, value: &'static str, x: f32, span: &'static str) -> Vec<Cell> {
    vec![(code, 72.0, ""), (price, 152.0, ""), (value, x, span)]
}

/// Page 1: a header of four cells and two rows. Page 2: `second`. All rows are of one table.
fn two_page_table_pdf(second: &[Vec<Cell>]) -> Vec<u8> {
    let first = [
        vec![
            ("Code", 72.0, ""),
            ("Price", 152.0, ""),
            ("Unit", 232.0, ""),
            ("Received", 376.0, ""),
        ],
        row("k00", "200", "1000", RIGHT, DOUBLE),
        row("k01", "201", "washer", 232.0, DOUBLE),
    ];
    // Objects 1 to 9 are fixed; the rows and then the cells follow them. ~keep
    let table_id = 9;
    let row_count = first.len() + second.len();
    let mut next_cell_id = table_id + 1 + row_count;
    let mut contents = [String::from("BT /F1 12 Tf\n"), String::from("BT /F1 12 Tf\n")];
    let mut rows = Vec::new();
    let mut cells = Vec::new();
    for (row_index, (page, words)) in first
        .iter()
        .map(|words| (0, words))
        .chain(second.iter().map(|words| (1, words)))
        .enumerate()
    {
        let row_id = table_id + 1 + row_index;
        let page_id = 3 + page * 2;
        let line = if page == 0 { row_index } else { row_index - first.len() };
        let mut kids = Vec::new();
        for &(word, x, attributes) in words {
            let mcid = cells.len();
            let y = 700 - 18 * line;
            contents[page].push_str(&format!(
                "/TD <</MCID {mcid}>> BDC 1 0 0 1 {x} {y} Tm ({word}) Tj EMC\n"
            ));
            cells.push(format!(
                "<< /Type /StructElem /S /TD /P {row_id} 0 R /Pg {page_id} 0 R /K {mcid} {attributes} >>"
            ));
            kids.push(format!("{next_cell_id} 0 R"));
            next_cell_id += 1;
        }
        rows.push(format!(
            "<< /Type /StructElem /S /TR /P {table_id} 0 R /K [{}] >>",
            kids.join(" ")
        ));
    }

    let row_ids: Vec<String> = (0..row_count)
        .map(|row| format!("{} 0 R", table_id + 1 + row))
        .collect();
    let page = |contents: usize, parents: usize| {
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 7 0 R >> >> \
             /Contents {contents} 0 R /StructParents {parents} >>"
        )
    };
    let stream = |content: &str| format!("<< /Length {} >>\nstream\n{content}ET\n\nendstream", content.len() + 3);
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /MarkInfo << /Marked true >> /StructTreeRoot 8 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
        page(4, 0),
        stream(&contents[0]),
        page(6, 1),
        stream(&contents[1]),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        "<< /Type /StructTreeRoot /K [9 0 R] >>".to_string(),
        format!("<< /Type /StructElem /S /Table /P 8 0 R /K [{}] >>", row_ids.join(" ")),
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

/// The column count and each cell's text and column span of the second page's table.
fn second_page(second: &[Vec<Cell>]) -> (usize, Vec<Vec<(String, u32)>>) {
    let document = PdfDocument::from_bytes(two_page_table_pdf(second)).unwrap();
    let mut tables = document.extract_tagged_tables(1).unwrap();
    assert_eq!(tables.len(), 1);
    let table = tables.remove(0);
    let cells = table
        .rows
        .into_iter()
        .map(|row| row.cells.into_iter().map(|cell| (cell.text, cell.colspan)).collect())
        .collect();
    (table.col_count, cells)
}

fn expected(rows: &[&[(&str, u32)]]) -> Vec<Vec<(String, u32)>> {
    rows.iter()
        .map(|row| row.iter().map(|&(text, span)| (text.to_string(), span)).collect())
        .collect()
}

/// Words at the left and numbers at the right of the double-width column, as in the issue.
fn alternating(span: &'static str) -> Vec<Vec<Cell>> {
    vec![
        row("k40", "240", "2480", RIGHT, span),
        row("k41", "241", "bracket", 232.0, span),
        row("k42", "242", "2554", RIGHT, span),
        row("k43", "243", "spring", 232.0, span),
    ]
}

/// The same rows placed by position, where the double-width column is read as two.
fn placed_by_position() -> Vec<Vec<(String, u32)>> {
    expected(&[
        &[("k40", 1), ("240", 1), ("", 1), ("2480", 1)],
        &[("k41", 1), ("241", 1), ("bracket", 1), ("", 1)],
        &[("k42", 1), ("242", 1), ("", 1), ("2554", 1)],
        &[("k43", 1), ("243", 1), ("spring", 1), ("", 1)],
    ])
}

#[test]
fn identical_spans_keep_the_double_width_column_whole() {
    assert_eq!(
        second_page(&alternating(DOUBLE)),
        (
            3,
            expected(&[
                &[("k40", 1), ("240", 1), ("2480", 1)],
                &[("k41", 1), ("241", 1), ("bracket", 1)],
                &[("k42", 1), ("242", 1), ("2554", 1)],
                &[("k43", 1), ("243", 1), ("spring", 1)],
            ])
        )
    );
}

#[test]
fn differing_spans_put_each_cell_at_the_sum_of_the_spans_before_it() {
    let rows = [
        row("k40", "240", "2480", RIGHT, DOUBLE),
        vec![("k41", 72.0, DOUBLE), ("bracket", 232.0, DOUBLE)],
    ];
    assert_eq!(
        second_page(&rows),
        (
            4,
            expected(&[&[("k40", 1), ("240", 1), ("2480", 2)], &[("k41", 2), ("bracket", 2)]])
        )
    );
}

#[test]
fn spans_that_do_not_add_up_are_placed_by_position() {
    for span in [
        "/A << /O /Table /ColSpan 3 >>",
        "/A << /O /Table /ColSpan 2000000000 >>",
    ] {
        assert_eq!(second_page(&alternating(span)), (4, placed_by_position()), "{span}");
    }
}

#[test]
fn a_row_span_leaves_the_rows_to_their_positions() {
    let mut rows = alternating(DOUBLE);
    rows[3][0].2 = "/A << /O /Table /RowSpan 2 >>";
    assert_eq!(second_page(&rows), (4, placed_by_position()));
}

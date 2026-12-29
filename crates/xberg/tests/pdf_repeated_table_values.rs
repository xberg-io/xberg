//! A value was dropped from the text when any row of a returned table held an equal one, so the
//! dates and amounts of rows the table missed vanished from the document.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::ExtractionConfig;

const ROWS: [[&str; 4]; 9] = [
    ["Date", "Description", "Paid", "Balance"],
    [
        "01/03/2026",
        "Acme Supplies and Stationery Limited, York",
        "1,118.11",
        "5,120.11",
    ],
    ["01/03/2026", "Northwind Water", "1,118.11", "4,002.00"],
    [
        "02/03/2026",
        "Contoso Rail tickets for the March meetings",
        "45.00",
        "3,957.00",
    ],
    ["02/03/2026", "Fabrikam Power", "45.00", "3,912.00"],
    [
        "03/03/2026",
        "Tailspin Media advertising, spring season",
        "19.99",
        "3,892.01",
    ],
    ["03/03/2026", "Woodgrove Fees", "12.40", "3,879.61"],
    [
        "04/03/2026",
        "Litware Stores furniture for two new offices",
        "301.10",
        "3,578.51",
    ],
    ["04/03/2026", "Proseware Rent", "950.00", "2,628.51"],
];
const COLUMNS: [u32; 4] = [60, 170, 385, 430];
const EDGES: [u32; 5] = [54, 164, 334, 424, 524];

/// The statement with every even row, the header among them, filled cell by cell. The rows between them
/// are indented and their descriptions run into the next column, so they are no rows of the grid.
fn statement() -> Vec<u8> {
    let mut stream = String::from("0.9 0.9 0.9 rg\n");
    for row in (0..ROWS.len()).step_by(2) {
        let bottom = 700 - 20 * row as u32;
        for cell in EDGES.windows(2) {
            stream += &format!("{} {bottom} {} 20 re f\n", cell[0], cell[1] - cell[0]);
        }
    }
    stream += "0 0 0 rg\n";
    for (row, cells) in ROWS.iter().enumerate() {
        let baseline = 706 - 20 * row as u32;
        for (x, cell) in COLUMNS.iter().map(|x| x + 5 * (row as u32 % 2)).zip(cells) {
            stream += &format!("BT /F1 10 Tf 1 0 0 1 {x} {baseline} Tm ({cell}) Tj ET\n");
        }
    }
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> \
         /Contents 4 0 R >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn a_value_that_repeats_between_rows_is_printed_as_often_as_the_page_prints_it() {
    let config = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        use_cache: false,
        ..Default::default()
    };
    let document = extract_bytes_document_blocking(&statement(), "application/pdf", &config).unwrap();
    let [table] = document.tables.as_slice() else {
        panic!("expected one table: {}", document.content);
    };
    assert!(
        table.cells.len() < ROWS.len(),
        "the grid no longer misses rows: {:?}",
        table.cells
    );
    for value in ROWS.iter().skip(1).flatten() {
        let printed = ROWS.iter().flatten().filter(|cell| *cell == value).count();
        assert_eq!(
            document.content.matches(value).count(),
            printed,
            "{value}: {}",
            document.content
        );
    }
}

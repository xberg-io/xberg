//! A diagonal watermark over a ruled schedule must not change the schedule's table (#4257).

use super::*;

/// A one-page PDF of `content` on a US Letter page.
fn page_pdf(content: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let objects = [
        "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_string(),
        "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_string(),
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /Helvetica 5 0 R >> >> >>\nendobj\n"
            .to_string(),
        format!(
            "4 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
            content.len()
        ),
        "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\nendobj\n"
            .to_string(),
    ];
    for object in &objects {
        offsets.push(pdf.len());
        pdf.extend_from_slice(object.as_bytes());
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

const BODY_ROWS: u32 = 8;

/// A label row one rule and a wide gap above the body rows, with `overlay` drawn after it.
fn ruled_schedule(overlay: &str) -> Vec<u8> {
    let mut content = String::from("72 686 m 290 686 l S\nBT /Helvetica 10 Tf\n");
    for (x, label) in [(72, "Security"), (150, "Shares"), (220, "Value")] {
        content.push_str(&format!("1 0 0 1 {x} 700 Tm ({label}) Tj\n"));
    }
    for row in 0..BODY_ROWS {
        let y = 672 - row * 14;
        let cells = [
            format!("Alder{row}"),
            format!("{}", row + 2),
            format!("{},250,604.00", row + 8),
        ];
        for (x, cell) in [72, 150, 220].into_iter().zip(cells) {
            content.push_str(&format!("1 0 0 1 {x} {y} Tm ({cell}) Tj\n"));
        }
    }
    content.push_str(overlay);
    content.push_str("ET\n");
    page_pdf(&content)
}

fn table_cells(bytes: &[u8]) -> Vec<Vec<Vec<String>>> {
    let mut doc = NativeDocument::open_bytes(bytes).expect("open the schedule page");
    extract_tables_heuristic(
        &mut doc,
        false,
        &HashSet::new(),
        Default::default(),
        &mut TablePagePaths::default(),
        None,
    )
    .expect("heuristic extraction")
    .tables
    .into_iter()
    .map(|table| table.cells)
    .collect()
}

#[test]
fn should_read_the_same_ruled_table_when_a_diagonal_watermark_crosses_it() {
    let clean = table_cells(&ruled_schedule(""));
    let [cells] = clean.as_slice() else {
        panic!("expected one table without the watermark, got {clean:?}");
    };
    assert_eq!(cells[0], ["Security", "Shares", "Value"], "{cells:?}");
    assert_eq!(cells.len(), BODY_ROWS as usize + 1, "{cells:?}");

    let marked = table_cells(&ruled_schedule(
        "/Helvetica 30 Tf 0.7071 0.7071 -0.7071 0.7071 110 480 Tm (SYNTHETIC - NOT A REAL STATEMENT) Tj\n",
    ));

    assert_eq!(marked, clean);
}

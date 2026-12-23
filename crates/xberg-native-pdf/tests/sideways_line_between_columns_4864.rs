//! A sideways line in the gutter between two columns must stay out of the right column
//! when `PdfDocument::extract_text` assembles the page (GH#4864).

use xberg_native_pdf::PdfDocument;

const LEFT: [&str; 10] = [
    "The committee met in the north hall",
    "and heard the report of the year.",
    "Spending on the library rose again",
    "while the pool stayed closed for",
    "repairs to the roof and the pumps.",
    "Members asked for a new schedule",
    "before the end of the autumn term.",
    "The chair will bring a draft back",
    "at the next meeting in November.",
    "No other business was raised.",
];

const RIGHT: [&str; 10] = [
    "Visitors may park behind the hall",
    "on weekdays after half past five.",
    "The side door is locked at night.",
    "Please sign the book at the desk",
    "and take a badge from the tray.",
    "Return the badge when you leave.",
    "Coffee is served in the lobby.",
    "Minutes are posted each Friday.",
    "Copies cost ten cents a page.",
    "The office is closed on Sunday.",
];

fn line(x: i32, y: i32, text: &str) -> String {
    format!("BT /F1 9 Tf {x} {y} Td ({text}) Tj ET")
}

fn page(turned: bool) -> Vec<u8> {
    let mut body: Vec<String> = Vec::new();
    for (x, column) in [(72, LEFT), (290, RIGHT)] {
        for (index, text) in column.iter().enumerate() {
            body.push(line(x, 700 - 12 * index as i32, text));
        }
    }
    if turned {
        body.push("BT /F1 8 Tf 0 -1 1 0 270 660 Tm (ARCHIVE COPY 0007) Tj ET".to_string());
    }
    let stream = body.join("\n").into_bytes();
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
           /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        [
            format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes(),
            stream,
            b"\nendstream".to_vec(),
        ]
        .concat(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (number, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", number + 1).as_bytes());
        pdf.extend_from_slice(object);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let start = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn extract_text(pdf: Vec<u8>) -> String {
    PdfDocument::from_bytes(pdf)
        .expect("synthetic PDF opens")
        .extract_text(0)
        .expect("synthetic PDF text extracts")
}

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn sideways_line_in_the_gutter_does_not_split_the_right_column_sentence() {
    let without = compact(&extract_text(page(false)));
    let with = compact(&extract_text(page(true)));
    let right_paragraph = RIGHT.join(" ");

    assert!(without.contains(&right_paragraph), "control:\n{without}");
    assert!(
        with.contains(&right_paragraph),
        "turned line split the right column:\n{with}"
    );
    assert!(with.contains("ARCHIVE COPY 0007"), "turned line missing:\n{with}");
    let without_line = with
        .replacen(" ARCHIVE COPY 0007", "", 1)
        .replacen("ARCHIVE COPY 0007 ", "", 1);
    assert_eq!(
        compact(&without_line),
        without,
        "page order changed apart from the turned line:\n{with}"
    );
}

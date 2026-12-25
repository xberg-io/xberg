//! A page draws each letter twice for fake bold, and the second draw of a word's last letter also holds the
//! space after it. Each letter reads once and the words stay apart (#4623).

use xberg_native_pdf::document::PdfDocument;

/// Helvetica advances in thousandths of an em; a letter not listed is 520.
fn width(letter: char) -> u32 {
    match letter {
        ' ' | 'i' => 220,
        'e' => 533,
        'r' => 487,
        'a' => 519,
        't' => 327,
        'n' => 523,
        'g' => 526,
        'l' => 199,
        'C' => 579,
        _ => 520,
    }
}

/// `line` with every letter shown twice 0.04 em apart, each show under its own `Td`, then a line of text.
fn page(line: &str) -> Vec<u8> {
    let letters: Vec<char> = line.chars().collect();
    let mut content = String::from("q 10 0 0 10 72 710 cm BT /F1 1 Tf ");
    let (mut x, mut pen) = (1.0f32, 0.0f32);
    for (n, &letter) in letters.iter().enumerate() {
        if letter != ' ' {
            let space = if letters.get(n + 1) == Some(&' ') { " " } else { "" };
            content.push_str(&format!("{:.4} 0 Td ({letter}) Tj ", x - pen));
            content.push_str(&format!("0.0400 0 Td ({letter}{space}) Tj "));
            pen = x + 0.04;
        }
        x += width(letter) as f32 / 1000.0;
    }
    content.push_str("ET BT /F1 1 Tf 1 -2 Td (The server stores each file.) Tj ET Q");

    let widths: Vec<String> = (32u8..=126).map(|code| width(code as char).to_string()).collect();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding \
             /FirstChar 32 /LastChar 126 /Widths [{}] >>",
            widths.join(" ")
        ),
    ];
    let mut pdf = b"%PDF-1.6\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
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
fn should_read_each_letter_once_when_the_second_draw_of_a_last_letter_holds_the_space() {
    let doc = PdfDocument::from_bytes(page("Creating a File")).expect("open fixture");
    let text = doc.extract_text(0).expect("extract_text");
    assert_eq!(text.lines().next(), Some("Creating a File"), "{text:?}");
}

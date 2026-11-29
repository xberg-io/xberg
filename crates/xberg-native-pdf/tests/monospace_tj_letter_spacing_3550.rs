//! A `TJ` offset narrower than half a monospace cell is letter spacing, not a word space: FIPS 197
//! p38 sets its small caps `[(O)-150 (T)]` in a NimbusMonL subset that neither sets FixedPitch nor
//! has a monospace name, and read `ROTWORD()` as `RO TWO R D()` (#3550).

use xberg_native_pdf::document::PdfDocument;

/// Widths for codes 32..=126: every glyph 600 units, or a proportional face (`O` 778, `T` 611).
fn widths(monospace: bool) -> String {
    (32u8..=126)
        .map(|code| match (monospace, code) {
            (true, _) => "600",
            (false, b'O') => "778",
            (false, b'T') => "611",
            (false, _) => "500",
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One page drawing `O`, the offset and `T` as one `TJ` array at 7.97pt, the size set in `Tm`.
fn tracked_pdf(monospace: bool, offset: i32) -> Vec<u8> {
    let font = format!(
        "<< /Type /Font /Subtype /Type1 /BaseFont /TVRHWL+NimbusMonL-Regu /Encoding /WinAnsiEncoding \
         /FirstChar 32 /LastChar 126 /Widths [{}] >>",
        widths(monospace)
    );
    pdf_with_font(font, Vec::new(), offset)
}

/// The same page in a Type3 font whose glyph space is 10,000 units to the em: every glyph is
/// 6000 units, 0.6 em, wide.
fn type3_pdf(offset: i32) -> Vec<u8> {
    let widths = vec!["6000"; 95].join(" ");
    let font = format!(
        "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 6000 7000] /FontMatrix [0.0001 0 0 0.0001 0 0] \
         /CharProcs 6 0 R /Encoding << /Type /Encoding /Differences [79 /O 84 /T] >> \
         /FirstChar 32 /LastChar 126 /Widths [{widths}] /Resources << >> >>"
    );
    let glyph = "6000 0 0 0 5000 7000 d1 0 0 5000 7000 re f";
    let glyph = format!("<< /Length {} >>\nstream\n{glyph}\nendstream", glyph.len());
    pdf_with_font(
        font,
        vec!["<< /O 7 0 R /T 8 0 R >>".to_string(), glyph.clone(), glyph],
        offset,
    )
}

/// One page drawing `O`, the offset and `T` in font `font` (object 5), with `extra` objects
/// numbered from 6.
fn pdf_with_font(font: String, extra: Vec<String>, offset: i32) -> Vec<u8> {
    let content = format!("BT /F1 1 Tf 7.97 0 0 7.97 100 500 Tm [(O){offset} (T)] TJ ET");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        font,
    ];
    objects.extend(extra);
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", offsets.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n\r\n").as_bytes());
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

/// The page text and the page's characters, as extracted.
fn read(monospace: bool, offset: i32) -> (String, String) {
    let pdf = PdfDocument::from_bytes(tracked_pdf(monospace, offset)).expect("open fixture");
    let text = pdf.extract_text(0).expect("extract_text").trim().to_string();
    let chars = pdf
        .extract_chars(0)
        .expect("extract_chars")
        .iter()
        .map(|char| char.char)
        .collect();
    (text, chars)
}

#[test]
fn a_monospace_offset_under_half_a_cell_keeps_the_letters_one_word() {
    assert_eq!(read(true, -150), ("OT".to_string(), "OT".to_string()));
}

#[test]
fn a_monospace_offset_of_a_whole_cell_is_a_word_space() {
    assert_eq!(read(true, -600), ("O T".to_string(), "O T".to_string()));
}

#[test]
fn the_same_offset_in_a_proportional_face_is_a_word_space() {
    assert_eq!(read(false, -150), ("O T".to_string(), "O T".to_string()));
}

/// A Type3 font's widths are in its glyph space, not thousandths of an em: a 0.4 em offset is
/// past half its 0.6 em cell, so it is a word space.
#[test]
fn a_type3_offset_past_half_its_cell_is_a_word_space() {
    let pdf = PdfDocument::from_bytes(type3_pdf(-400)).expect("open fixture");
    let text = pdf.extract_text(0).expect("extract_text");
    assert_eq!(text.trim(), "O T");
}

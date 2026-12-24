//! The legacy predefined CMaps (ISO 32000-1 Table 118) declare a one-byte
//! codespace beside their two-byte ones, so ASCII mixed into CJK text is one
//! byte per code (§9.7.6.2).

use xberg_native_pdf::PdfDocument;

/// A page showing `content_hex` through a non-embedded Type0 font under `encoding`.
fn page(encoding: &str, ordering: &str, content_hex: &str, to_unicode: Option<&str>) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 20 40 Td <{content_hex}> Tj ET\n");
    let to_unicode_entry = if to_unicode.is_some() { "/ToUnicode 7 0 R " } else { "" };
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /STSong-Light /Encoding /{encoding} \
             /DescendantFonts [6 0 R] {to_unicode_entry}>>"
        ),
        format!(
            "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /STSong-Light \
             /CIDSystemInfo << /Registry (Adobe) /Ordering ({ordering}) /Supplement 0 >> /DW 1000 >>"
        ),
    ];
    if let Some(cmap) = to_unicode {
        objects.push(format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()));
    }

    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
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

fn text(pdf: Vec<u8>) -> String {
    let doc = PdfDocument::from_bytes(pdf).expect("synthetic PDF parses");
    doc.extract_text(0).expect("page extracts").trim().to_string()
}

#[test]
fn ascii_mixed_into_legacy_cjk_text_is_one_byte_per_code() {
    let cases = [
        ("GB-EUC-H", "GB1", "41D6D032", "A中2"),
        ("GBpc-EUC-H", "GB1", "41D6D032", "A中2"),
        ("GBK-EUC-H", "GB1", "41D6D032", "A中2"),
        ("GBK2K-H", "GB1", "41D6D08139EE3932", "A中\u{3400}2"),
        ("B5pc-H", "CNS1", "41A4A432", "A中2"),
        ("ETen-B5-H", "CNS1", "41A4A432", "A中2"),
        ("HKscs-B5-H", "CNS1", "41A4A432", "A中2"),
        ("EUC-H", "Japan1", "41A4A232", "Aあ2"),
        ("KSC-EUC-H", "Korea1", "41C7D132", "A한2"),
        ("KSCms-UHC-H", "Korea1", "41C7D132", "A한2"),
    ];
    for (encoding, ordering, hex, expected) in cases {
        assert_eq!(text(page(encoding, ordering, hex, None)), expected, "{encoding}");
    }
}

#[test]
fn two_byte_to_unicode_codespace_does_not_override_a_legacy_encoding() {
    let cmap = "begincmap 1 begincodespacerange <0000> <FFFF> endcodespacerange \
                3 beginbfchar <41> <0041> <D6D0> <4E2D> <32> <0032> endbfchar endcmap";
    assert_eq!(text(page("GBK-EUC-H", "GB1", "41D6D032", Some(cmap))), "A中2");
}

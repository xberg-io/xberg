//! A one-page PDF whose fonts reach the glyph decode fallbacks of text extraction: a TrueType font
//! whose ToUnicode maps code 1 to 8 chars and code 2 to 9, a Type 3 font whose glyph names resolve
//! to no Unicode, and a Type 0 Identity-H font without ToUnicode, and a Type 3 font that has a ToUnicode map without the codes it shows, so
//! its codes reach the shared unmapped-glyph fallback. Shared by the pins of #4181.

#![allow(dead_code)]

const TO_UNICODE: &[u8] = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
1 begincodespacerange <00> <FF> endcodespacerange\n\
2 beginbfchar <01> <00610062006300640065006600670068> <02> <006100620063006400650066006700680069> endbfchar\n\
endcmap end end";

pub fn fallback_pin_pdf(content: &str) -> Vec<u8> {
    let widths = vec!["500"; 224].join(" ");
    let objs: Vec<(String, Option<Vec<u8>>)> = vec![
        ("<< /Type /Catalog /Pages 2 0 R >>".into(), None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(), None),
        (
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << \
             /Font << /F1 5 0 R /F2 7 0 R /F3 9 0 R /F4 12 0 R >> >> >>"
                .into(),
            None,
        ),
        (String::new(), Some(content.as_bytes().to_vec())),
        (
            format!(
                "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Subset /FirstChar 32 /LastChar 255 \
                 /Widths [{widths}] /Encoding /WinAnsiEncoding /ToUnicode 6 0 R >>"
            ),
            None,
        ),
        (String::new(), Some(TO_UNICODE.to_vec())),
        (
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
             /FirstChar 65 /LastChar 66 /Widths [500 500] \
             /Encoding << /Type /Encoding /Differences [65 /g02 /g03] >> \
             /CharProcs << /g02 8 0 R /g03 8 0 R >> /Resources << >> >>"
                .into(),
            None,
        ),
        (String::new(), Some(b"500 0 d0 0 0 400 400 re f".to_vec())),
        (
            "<< /Type /Font /Subtype /Type0 /BaseFont /CIDF /Encoding /Identity-H /DescendantFonts [10 0 R] >>".into(),
            None,
        ),
        (
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /CIDF \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor 11 0 R /DW 600 >>"
                .into(),
            None,
        ),
        (
            "<< /Type /FontDescriptor /FontName /CIDF /Flags 32 /FontBBox [0 -200 1000 800] \
             /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >>"
                .into(),
            None,
        ),
        (
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
             /FirstChar 65 /LastChar 90 /Widths [500 500 500 500 500 500 500 500 500 500 500 500 500 500 500 \
             500 500 500 500 500 500 500 500 500 500 500] \
             /Encoding << /Type /Encoding /Differences [65 /g02 /g03] >> \
             /CharProcs << /g02 8 0 R /g03 8 0 R >> /Resources << >> /ToUnicode 6 0 R >>"
                .into(),
            None,
        ),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, (dict, stream)) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        if let Some(data) = stream {
            pdf.extend_from_slice(format!("{} 0 obj\n<< /Length {} >>\nstream\n", i + 1, data.len()).as_bytes());
            pdf.extend_from_slice(data);
            pdf.extend_from_slice(b"\nendstream\nendobj\n");
        } else {
            pdf.extend_from_slice(format!("{} 0 obj\n{dict}\nendobj\n", i + 1).as_bytes());
        }
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f\r\n", offsets.len() + 1).as_bytes());
    for off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n\r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

//! A minimal one-page PDF whose fonts and content stream cover the glyph decode paths of text
//! extraction: simple fonts (Type1, TrueType) with a ToUnicode CMap that expands a ligature and
//! maps a code to U+FFFD, a symbol font, a Type0 font with ToUnicode, TJ kerning and marked content.
//! Shared by the output pin and the allocation count of #3888.

#![allow(dead_code)]

const TO_UNICODE_SIMPLE: &[u8] = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
1 begincodespacerange <00> <FF> endcodespacerange\n\
3 beginbfchar <01> <00660069> <02> <FFFD> <03> <2014> endbfchar\n\
endcmap end end";

const TO_UNICODE_TYPE0: &[u8] = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
2 beginbfchar <0001> <00660066006C> <0002> <00E9> endbfchar\n\
1 beginbfrange <0041> <0045> <0041> endbfrange\n\
endcmap end end";

pub const GLYPH_PIN_CONTENT: &str = "\
/P << /MCID 0 >> BDC BT /F1 12 Tf 72 700 Td (Hello Type1 World) Tj ET EMC\n\
/P << /MCID 1 >> BDC BT /F1 12 Tf 72 680 Td [(Hel) -250 (lo) 120 (W) -400 (orld) 80 (kern)] TJ ET EMC\n\
/Span << /MCID 2 >> BDC BT /F2 12 Tf 72 660 Td (a\\001b\\002c\\003d) Tj 10 Tc (spaced) Tj 0 Tc ET EMC\n\
/P /MC0 BDC BT /F2 11 Tf 1 0 0 1 72 640 Tm 5 Tw (word space) Tj ET EMC\n\
/Span << /ActualText (Replaced) /MCID 4 >> BDC BT /F1 12 Tf 72 620 Td (original) Tj ET EMC\n\
/Artifact << /Type /Pagination >> BDC BT /F1 8 Tf 72 40 Td (Page 1) Tj ET EMC\n\
BT /F3 12 Tf 72 600 Td (abgd) Tj ET\n\
BT /F4 12 Tf 72 580 Td <004100420043000100020044> Tj ET\n\
BT /F4 12 Tf 72 560 Td [<0041> -300 <0001> 50 <0042> <0002>] TJ ET\n\
BT /F1 12 Tf 72 540 Td 1.5 Tc 90 Tz (scaled) Tj 100 Tz 0 Tc (' ) ' ET\n\
BT /F2 12 Tf 14 TL 72 520 Td (first) Tj T* (second) Tj ET\n";

pub fn glyph_pin_pdf(content: &str) -> Vec<u8> {
    let widths = vec!["500"; 224].join(" ");
    let font_simple = |subtype: &str, base: &str, extra: &str| {
        format!(
            "<< /Type /Font /Subtype /{subtype} /BaseFont /{base} /FirstChar 32 /LastChar 255 \
             /Widths [{widths}] {extra} >>"
        )
    };
    let objs: Vec<(String, Option<Vec<u8>>)> = vec![
        ("<< /Type /Catalog /Pages 2 0 R >>".into(), None),
        ("<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(), None),
        (
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << \
             /Font << /F1 5 0 R /F2 6 0 R /F3 8 0 R /F4 9 0 R >> /Properties << /MC0 << /MCID 3 >> >> >> >>"
                .into(),
            None,
        ),
        (String::new(), Some(content.as_bytes().to_vec())),
        (font_simple("Type1", "Helvetica", "/Encoding /WinAnsiEncoding"), None),
        (
            font_simple(
                "TrueType",
                "ABCDEF+Subset",
                "/Encoding /WinAnsiEncoding /ToUnicode 7 0 R",
            ),
            None,
        ),
        (String::new(), Some(TO_UNICODE_SIMPLE.to_vec())),
        (font_simple("Type1", "Symbol", ""), None),
        (
            "<< /Type /Font /Subtype /Type0 /BaseFont /CIDF /Encoding /Identity-H \
             /DescendantFonts [10 0 R] /ToUnicode 12 0 R >>"
                .into(),
            None,
        ),
        (
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /CIDF \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor 11 0 R /DW 600 /W [1 [800 400]] >>"
                .into(),
            None,
        ),
        (
            "<< /Type /FontDescriptor /FontName /CIDF /Flags 32 /FontBBox [0 -200 1000 800] \
             /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >>"
                .into(),
            None,
        ),
        (String::new(), Some(TO_UNICODE_TYPE0.to_vec())),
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

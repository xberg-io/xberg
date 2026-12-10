//! An embedded Type 1 font program (`/FontFile`, as pdfTeX writes for every
//! Computer Modern font) must be drawn from its own outlines, not from a
//! substitute font chosen by name.
#![cfg(feature = "pdf")]

/// A Type 1 charstring number (Type 1 Font Format, section 6.2), for |v| <= 1131.
fn number(v: i32) -> Vec<u8> {
    let magnitude = v.unsigned_abs();
    if magnitude <= 107 {
        return vec![(v + 139) as u8];
    }
    let rest = magnitude - 108;
    let lead = if v > 0 { 247 } else { 251 };
    vec![lead + (rest / 256) as u8, (rest % 256) as u8]
}

/// A glyph 1000 units wide whose outline is a square 800 units across from
/// `bottom` to `bottom + height`.
fn square(bottom: i32, height: i32) -> Vec<u8> {
    let (hsbw, rmoveto, rlineto, closepath, endchar) = (13, 21, 5, 9, 14);
    let mut charstring = Vec::new();
    for (operands, operator) in [
        (&[0, 1000][..], hsbw),
        (&[100, bottom], rmoveto),
        (&[800, 0], rlineto),
        (&[0, height], rlineto),
        (&[-800, 0], rlineto),
        (&[], closepath),
        (&[], endchar),
    ] {
        operands.iter().for_each(|&v| charstring.extend(number(v)));
        charstring.push(operator);
    }
    charstring
}

/// A Type 1 program whose built-in encoding maps code 65 to `/lowbox`; `/otherbox`
/// is reachable only through `/Differences` and `/A`, a square above the baseline,
/// only through StandardEncoding. The squares below the baseline lie where no
/// substitute font or fallback box ever draws. Returns the program and the length
/// of its clear-text part.
fn type1_program() -> (Vec<u8>, usize) {
    let clear = b"%!PS-AdobeFont-1.0: XbergTest 001\n/FontName /XbergTest def\n\
        /FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/FontBBox {0 -600 1000 400} readonly def\n\
        /Encoding 256 array 0 1 255 {1 index exch /.notdef put} for dup 65 /lowbox put readonly def\n\
        currentfile eexec\n"
        .to_vec();
    let notdef = [number(0), number(500), vec![13, 14]].concat();
    let mut private = b"/lenIV -1 def /CharStrings 4 dict dup begin\n".to_vec();
    for (name, charstring) in [
        ("/.notdef", notdef),
        ("/lowbox", square(-600, 500)),
        ("/otherbox", square(-600, 500)),
        ("/A", square(100, 300)),
    ] {
        private.extend(format!("{name} {} RD ", charstring.len()).into_bytes());
        private.extend(charstring);
        private.extend(b" ND\n");
    }
    private.extend(b"end");
    // eexec encryption (section 7.1) after four bytes of padding, binary as pdfTeX embeds it.
    let mut key: u16 = 55665;
    let mut program = clear.clone();
    for plain in [0u8; 4].iter().chain(&private) {
        let cipher = plain ^ (key >> 8) as u8;
        key = (u16::from(cipher).wrapping_add(key))
            .wrapping_mul(52845)
            .wrapping_add(22719);
        program.push(cipher);
    }
    (program, clear.len())
}

/// A 300x200 page showing `text` at 100 pt from (50, 150) in the program, under the font
/// dictionary entry `encoding` (empty for none) and descriptor `flags`.
fn pdf_with_type1_font(encoding: &str, flags: u32, text: &str) -> Vec<u8> {
    let (program, clear_len) = type1_program();
    let content = format!("BT /F1 100 Tf 50 150 Td ({text}) Tj ET").into_bytes();
    let content = content.as_slice();
    let stream = |dict: String, data: &[u8]| {
        [
            dict.into_bytes(),
            b"\nstream\n".to_vec(),
            data.to_vec(),
            b"\nendstream".to_vec(),
        ]
        .concat()
    };
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R \
          /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        stream(format!("<< /Length {} >>", content.len()), content),
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /XbergTest /FirstChar 65 /LastChar 66 \
             /Widths [1000 1000] {encoding} /FontDescriptor 6 0 R >>"
        )
        .into_bytes(),
        format!(
            "<< /Type /FontDescriptor /FontName /XbergTest /Flags {flags} /FontBBox [0 -600 1000 400] \
             /ItalicAngle 0 /Ascent 0 /Descent -600 /CapHeight 0 /StemV 80 /FontFile 7 0 R >>"
        )
        .into_bytes(),
        stream(
            format!(
                "<< /Length {} /Length1 {clear_len} /Length2 {} /Length3 0 >>",
                program.len(),
                program.len() - clear_len
            ),
            &program,
        ),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend(format!("{} 0 obj\n", index + 1).into_bytes());
        pdf.extend(object);
        pdf.extend(b"\nendobj\n");
    }
    let (xref, size) = (pdf.len(), objects.len() + 1);
    pdf.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").into_bytes());
    offsets
        .iter()
        .for_each(|offset| pdf.extend(format!("{offset:010} 00000 n \n").into_bytes()));
    pdf.extend(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").into_bytes());
    pdf
}

/// Fraction of the pixels in columns `x` and rows `y` darker than luma 128.
fn dark_fraction(image: &image::GrayImage, x: std::ops::Range<u32>, y: std::ops::Range<u32>) -> f64 {
    let (columns, rows) = (x.len(), y.len());
    let dark = y
        .flat_map(|row| x.clone().map(move |column| (column, row)))
        .filter(|&(column, row)| image.get_pixel(column, row).0[0] < 128)
        .count();
    dark as f64 / (columns * rows) as f64
}

fn render(pdf: &[u8]) -> image::GrayImage {
    let png = xberg::render_pdf_page_to_png(pdf, 0, Some(72), None).expect("render the page");
    image::load_from_memory(&png).expect("decode png").to_luma8()
}

#[test]
fn embedded_type1_glyphs_paint_from_their_own_outlines() {
    let image = render(&pdf_with_type1_font(
        "/Encoding << /Differences [66 /otherbox] >>",
        4,
        "AB",
    ));
    // At 72 dpi a point is a pixel. Each square spans 80 pt across and 10-60 pt below
    // the baseline (image row 50): A's from x 60, B's a 100 pt /Widths advance later. ~keep
    let a = dark_fraction(&image, 65..135, 65..105);
    let b = dark_fraction(&image, 165..235, 65..105);
    let above_baseline = dark_fraction(&image, 0..300, 0..48);
    assert!(
        a > 0.95,
        "code 65 (built-in encoding) must paint its square, inked {a:.3}"
    );
    assert!(b > 0.95, "code 66 (/Differences) must paint its square, inked {b:.3}");
    assert_eq!(
        above_baseline, 0.0,
        "StandardEncoding's /A must not paint: a dictionary without /BaseEncoding keeps the built-in base"
    );
}

/// An `/Encoding` name is the base encoding even where the program's built-in encoding
/// gives the code another glyph (ISO 32000-1 9.6.6.1).
#[test]
fn a_named_encoding_wins_over_the_built_in_encoding() {
    let image = render(&pdf_with_type1_font("/Encoding /StandardEncoding", 32, "A"));
    // StandardEncoding's /A spans 10-40 pt above the baseline; the built-in /lowbox lies below it. ~keep
    let a = dark_fraction(&image, 65..135, 15..35);
    let below_baseline = dark_fraction(&image, 0..300, 52..200);
    assert!(a > 0.95, "code 65 must paint StandardEncoding's /A, inked {a:.3}");
    assert_eq!(below_baseline, 0.0, "the built-in encoding's /lowbox must not paint");
}

/// With no `/Encoding` the built-in encoding is the base, even for a non-symbolic font
/// that also holds StandardEncoding's glyph for the code.
#[test]
fn without_an_encoding_the_built_in_encoding_wins() {
    let image = render(&pdf_with_type1_font("", 32, "A"));
    let a = dark_fraction(&image, 65..135, 65..105);
    let above_baseline = dark_fraction(&image, 0..300, 0..48);
    assert!(a > 0.95, "code 65 must paint the built-in /lowbox, inked {a:.3}");
    assert_eq!(above_baseline, 0.0, "StandardEncoding's /A must not paint");
}

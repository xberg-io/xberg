//! A `CIDFontType0`'s codes are CIDs, resolved through the CFF — never
//! through the font's `cmap` table.
//!
//! ISO 32000-1:2008 §9.7.4.2 (`docs/spec/pdf.md`:18643-18652) gives the two
//! cases for a CIDFont with a CFF program:
//!
//! > The "CFF" font program has a Top DICT that uses CIDFont operators: The
//! > CIDs shall be used to determine the GID value for the glyph procedure
//! > using the charset table in the CFF program.
//!
//! > The "CFF" font program has a Top DICT that does not use CIDFont
//! > operators: The CIDs shall be used directly as GID values.
//!
//! Either way the route runs through the CFF. The `cmap` belongs to the Type 2
//! mechanism, which the same clause describes separately as TrueType's way of
//! mapping "character codes to glyph indices".
//!
//! The trap is that Table 126 (pdf.md:19786) *requires* an OpenType
//! `CIDFontType0` to include a `cmap` table. Its presence therefore says
//! nothing about how codes should be resolved — but the renderer dispatched on
//! "does this font have a Unicode cmap?" and let that win, sending CIDs
//! through a Unicode lookup where they resolved to glyph 0. A real page whose
//! entire content was one `Tj` rendered blank for that reason.
//!
//! The fixture font is the repo's own `StandardSymbolsPS.otf`: an `OTTO`
//! (CFF) program that carries a `cmap`, which is exactly the shape that
//! triggered the misdispatch.

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

const OTF: &[u8] = include_bytes!("../fixtures/fonts/StandardSymbolsPS.otf");

/// A page showing four glyphs by GID through an Identity-H CIDFontType0.
fn page_with_cid_keyed_cff() -> Vec<u8> {
    // Identity-H makes code == CID; this CFF has no CIDFont operators in its
    // Top DICT, so the CIDs are used directly as GID values. GID 0 is
    // .notdef, so ask for four real glyphs.
    let content = b"BT /F1 36 Tf 20 40 Td <0001000200030004> Tj ET\n".to_vec();

    let mut pdf = Vec::new();
    let mut off = [0usize; 10];
    macro_rules! push {
        ($s:expr) => {
            pdf.extend_from_slice($s.as_bytes())
        };
    }
    push!("%PDF-1.7\n");
    off[1] = pdf.len();
    push!("1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
    off[2] = pdf.len();
    push!("2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");
    off[3] = pdf.len();
    push!(
        "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] \
         /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n"
    );
    off[4] = pdf.len();
    push!(format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()));
    pdf.extend_from_slice(&content);
    push!("endstream\nendobj\n");
    off[5] = pdf.len();
    push!(
        "5 0 obj\n<< /Type /Font /Subtype /Type0 /BaseFont /StandardSymbolsPS \
         /Encoding /Identity-H /DescendantFonts [6 0 R] >>\nendobj\n"
    );
    off[6] = pdf.len();
    push!(
        "6 0 obj\n<< /Type /Font /Subtype /CIDFontType0 /BaseFont /StandardSymbolsPS \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
         /FontDescriptor 7 0 R /DW 1000 >>\nendobj\n"
    );
    off[7] = pdf.len();
    push!(
        "7 0 obj\n<< /Type /FontDescriptor /FontName /StandardSymbolsPS /Flags 4 \
         /FontBBox [-200 -300 1200 1000] /ItalicAngle 0 /Ascent 900 /Descent -200 \
         /CapHeight 700 /StemV 80 /FontFile3 8 0 R >>\nendobj\n"
    );
    off[8] = pdf.len();
    push!(format!(
        "8 0 obj\n<< /Subtype /OpenType /Length {} >>\nstream\n",
        OTF.len()
    ));
    pdf.extend_from_slice(OTF);
    push!("\nendstream\nendobj\n");

    let xref = pdf.len();
    push!("xref\n0 9\n0000000000 65535 f \r\n");
    for offset in &off[1..=8] {
        push!(format!("{:010} 00000 n \r\n", offset));
    }
    push!(format!(
        "trailer\n<< /Size 9 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    pdf
}

#[test]
fn glyphs_render_for_a_cid_keyed_cff_that_also_carries_a_cmap() {
    let doc = PdfDocument::from_bytes(page_with_cid_keyed_cff()).expect("synthetic PDF parses");
    let img = render_page(&doc, 0, &RenderOptions::default()).expect("page renders");
    let px = image::load_from_memory(&img.data).expect("PNG decodes").to_rgba8();

    let inked = px
        .pixels()
        .filter(|p| p[3] > 0 && (u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])) / 3 < 200)
        .count();

    assert!(
        inked > 200,
        "no glyphs were painted ({inked} inked pixels) — the CIDs are being \
         resolved through the font's cmap instead of its CFF"
    );
}

// Generated CID-keyed CFF1. The format-0 charset maps CIDs 100, 200 and
// 201 to GIDs 1, 2 and 3. GID 1 consists of width 333 and endchar. GIDs
// 2 and 3 each draw a rectangle. All glyphs use one private dictionary.
const CONTROL_CFF: &str = concat!(
    "01000401000101010d426c616e6b434944546573740001010121",
    "1c01871c01888b0c1e1c00ca0c221c004f0f1c005b111c00890c",
    "241c00560c2500020101060e41646f62654964656e7469747900",
    "0000006400c800c9000000000000040101020516270ef7e10ebd",
    "8b15f8248b8bf8ecfc248b8bfcec050ebd8b15f8248b8bf8ecfc",
    "248b8bfcec050e00010101081c00041c0095121c01f414",
    ">",
);

#[test]
fn should_decode_width_only_cff_cid_with_c0_label_as_space() {
    use skrifa::outline::OutlinePen;
    use skrifa::raw::TableProvider;
    use skrifa::raw::ps::cff::CffFontRef;
    use skrifa::{FontRef, GlyphId};
    use xberg_native_pdf::object::{Object, ObjectRef};

    #[derive(Default)]
    struct Segments(usize);

    impl OutlinePen for Segments {
        fn move_to(&mut self, _: f32, _: f32) {}
        fn line_to(&mut self, _: f32, _: f32) {
            self.0 += 1;
        }
        fn quad_to(&mut self, _: f32, _: f32, _: f32, _: f32) {
            self.0 += 1;
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, _: f32, _: f32) {
            self.0 += 1;
        }
        fn close(&mut self) {}
    }

    let content = "BT /F1 24 Tf 20 40 Td [<00C9006400C9> <00C8>] TJ ET\n";
    let cmap = "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n\
                3 beginbfchar\n<0064> <0007>\n<00C8> <0007>\n<00C9> <0041>\nendbfchar\n";
    let stream = |dict: &str, data: &str| format!("<< /Length {} {dict} >>\nstream\n{data}\nendstream", data.len());
    let mut objects = [
        (1, "<< /Type /Catalog /Pages 2 0 R >>".into()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R \
                /Resources << /Font << /F1 5 0 R >> >> >>"
                .into(),
        ),
        (4, stream("", content)),
        (
            5,
            "<< /Type /Font /Subtype /Type0 /BaseFont /BlankCIDTest /Encoding /Identity-H \
                /DescendantFonts [6 0 R] /ToUnicode 9 0 R >>"
                .into(),
        ),
        (
            6,
            "<< /Type /Font /Subtype /CIDFontType0 /BaseFont /BlankCIDTest \
                /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
                /FontDescriptor 7 0 R /DW 500 /W [100 [333]] >>"
                .into(),
        ),
        (
            7,
            "<< /Type /FontDescriptor /FontName /BlankCIDTest /Flags 4 /FontBBox [0 0 500 700] \
                /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile3 8 0 R >>"
                .into(),
        ),
        (
            8,
            stream("/Subtype /CIDFontType0C /Filter /ASCIIHexDecode", CONTROL_CFF),
        ),
        (9, stream("", cmap)),
    ];
    let load_font = |objects: &[(u32, String)]| {
        let doc = PdfDocument::from_bytes(crate::common::build_pdf_from_objects(objects))
            .expect("synthetic CID CFF PDF parses");
        doc.get_or_load_font_for_rendering(&Object::Reference(ObjectRef::new(5, 0)))
            .expect("font loads through the document")
    };
    let font = load_font(&objects);
    assert_eq!(font.cid_font_type.as_deref(), Some("CIDFontType0"));
    assert!(font.cid_to_gid_map.is_none());
    let charset = font.cff_cid_to_gid.as_ref().expect("CID-keyed CFF charset");
    assert_eq!(charset.get(&100), Some(&1));
    assert_eq!(charset.get(&200), Some(&2));
    assert_eq!(charset.get(&201), Some(&3));
    assert_eq!(font.get_glyph_width(100), 333.0);

    let face = FontRef::new(font.embedded_font_data.as_ref().expect("embedded font")).expect("OpenType wrapper");
    let table = face.cff().expect("embedded CFF table");
    let outline = CffFontRef::new_cff(table.offset_data().as_bytes(), 0, Some(1000)).expect("valid CID CFF");
    let segments = |cid| {
        let glyph = GlyphId::from(charset[&cid]);
        let fd = outline.subfont_index(glyph).expect("font dictionary for GID");
        let subfont = outline.subfont(fd, &[]).expect("load font dictionary");
        let mut pen = Segments::default();
        outline
            .draw(&subfont, glyph, &[], None, &mut pen)
            .expect("glyph program runs successfully");
        pen.0
    };
    assert_eq!(segments(100), 0);
    assert!(segments(200) > 0);
    assert!(segments(201) > 0);
    assert_eq!(font.char_to_unicode(200).as_deref(), Some("\u{FFFD}"));
    assert_eq!(font.char_to_unicode(201).as_deref(), Some("A"));

    for (original, replacement) in [
        ("f7e10e", "f7e100"),     // Reserved operator replaces endchar.
        ("1c01f414", "1cfeb315"), // Set nominalWidthX to -333, cancelling the charstring advance.
    ] {
        assert!(CONTROL_CFF.contains(original));
        let program = CONTROL_CFF.replacen(original, replacement, 1);
        objects[7].1 = stream("/Subtype /CIDFontType0C /Filter /ASCIIHexDecode", &program);
        let invalid = load_font(&objects);
        assert_eq!(invalid.cff_cid_to_gid.as_ref().and_then(|map| map.get(&100)), Some(&1));
        assert_eq!(
            invalid.char_to_unicode(100).as_deref(),
            Some("\u{FFFD}"),
            "{replacement}"
        );
    }

    objects[7].1 = stream("/Subtype /CIDFontType0C /Filter /ASCIIHexDecode", CONTROL_CFF);
    objects[5].1 = objects[5].1.replace("[100 [333]]", "[100 [0]]");
    let zero_pdf_advance = load_font(&objects);
    assert_eq!(zero_pdf_advance.get_glyph_width(100), 0.0);
    assert_eq!(zero_pdf_advance.char_to_unicode(100).as_deref(), Some("\u{FFFD}"));
    assert_eq!(font.char_to_unicode(100).as_deref(), Some(" "));
}

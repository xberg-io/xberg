//! Symbolic fonts that only have a name like Symbol or ZapfDingbats. The charts of the standard fonts
//! describe those two. Another font keeps the characters that its embedded program gives the codes.

use super::named_base_encoding::{cff_program, cff_program_with_name, type1_program};
use super::*;

/// A symbolic font whose descriptor embeds `program` under `font_file_key`.
fn symbolic_font(font: &str, font_file_key: &str, file_entries: &str, program: &[u8]) -> FontInfo {
    let hex: String = program.iter().map(|byte| format!("{byte:02X}")).collect();
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        &format!("<< /Type /Font {font} /FontDescriptor 4 0 R >>"),
        &format!("<< /Type /FontDescriptor /FontName /Foo /Flags 4 /{font_file_key} 5 0 R >>"),
        &format!(
            "<< {file_entries} /Filter /ASCIIHexDecode /Length {} >>\nstream\n{hex}>\nendstream",
            hex.len() + 1
        ),
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();
    FontInfo::from_dict(&font, &doc).expect("FontInfo::from_dict")
}

type TrueTypeTestSubtable<'a> = (u16, u16, &'a [(u16, u16)]);

/// A TrueType font with one format 4 cmap subtable for each `(platform, encoding, code to glyph)`.
fn truetype_font(font: &str, subtables: &[TrueTypeTestSubtable<'_>]) -> FontInfo {
    let mut records = vec![0, subtables.len() as u16];
    let mut tables = Vec::new();
    for (platform, encoding, glyphs) in subtables {
        let offset = 4 + 8 * subtables.len() + 2 * tables.len();
        records.extend([*platform, *encoding, 0, offset as u16]);
        let codes = || glyphs.iter().map(|(code, _)| *code).chain([0xFFFF]);
        let segments = glyphs.len() as u16 + 1;
        tables.extend([4, 16 + 8 * segments, 0, 2 * segments, 0, 0, 0]);
        tables.extend(codes());
        tables.push(0);
        tables.extend(codes());
        tables.extend(glyphs.iter().map(|(code, glyph)| glyph.wrapping_sub(*code)));
        tables.push(1);
        tables.extend(codes().map(|_| 0));
    }
    let length = 2 * (records.len() + tables.len()) as u16;
    let header = [0x0001, 0x0000, 1, 16, 0, 0, 0x636D, 0x6170, 0, 0, 0, 28, 0, length];
    let program: Vec<u8> = [&header[..], &records, &tables]
        .concat()
        .into_iter()
        .flat_map(u16::to_be_bytes)
        .collect();
    symbolic_font(&format!("/Subtype /TrueType {font}"), "FontFile2", "", &program)
}

fn type1_font(font: &str, program: &str) -> FontInfo {
    symbolic_font(&format!("/Subtype /Type1 {font}"), "FontFile", "", program.as_bytes())
}

/// A Type 1 font with a Type 1C program that gives each listed code the glyph with this string ID.
fn type1c_font(font: &str, glyphs: &[(u8, u16)]) -> FontInfo {
    let font = format!("/Subtype /Type1 {font}");
    symbolic_font(&font, "FontFile3", "/Subtype /Type1C", &cff_program(glyphs))
}

fn assert_codes(font: &FontInfo, expected: &[(u32, &str)]) {
    for &(code, text) in expected {
        assert_eq!(
            font.char_to_unicode(code).as_deref(),
            Some(text),
            "{} code 0x{code:02X}",
            font.base_font
        );
    }
}

const WIN_ANSI: &str = "/Encoding /WinAnsiEncoding";
const DIAMOND: u16 = 0x25C6;
const DIVISION: u16 = 0xF7;

/// The Mac cmap gives code 0xB8 glyph 5, which is a diamond. Glyph 0xB8 is another one.
#[test]
fn a_mac_cmap_and_a_unicode_cmap_come_before_the_chart() {
    let subtables: &[TrueTypeTestSubtable<'_>] = &[
        (1, 0, &[(0xB8, 5)]),
        (3, 1, &[(DIVISION, 9), (DIAMOND, 5), (0x263A, 0xB8)]),
    ];
    for name in [
        "Geosymbol",
        "ABCDEF+Geosymbol",
        "ABCDEF+Symbol-Geometric",
        "Symbol,Geometric",
    ] {
        for encoding in ["", WIN_ANSI] {
            let font = truetype_font(&format!("/BaseFont /{name} {encoding}"), subtables);
            // The program has nothing for code 0x61.
            assert_codes(&font, &[(0xB8, "◆"), (0x61, "α")]);
        }
    }
    for name in [
        "Symbol",
        "ABCDEF+Symbol",
        "ABCDEF+SymbolMT",
        "Symbol,Bold",
        "ABCDEF+SymbolMT-BoldItalic",
    ] {
        let font = truetype_font(&format!("/BaseFont /{name}"), subtables);
        assert_codes(&font, &[(0xB8, "÷"), (0x61, "α")]);
    }
}

/// With a Unicode cmap only, nothing says which glyph a code draws. A character that the program has
/// a glyph for is right, whatever glyph has the number of the code.
#[test]
fn a_unicode_cmap_alone_confirms_the_chart_or_the_encoding() {
    let letters: &[(u16, u16)] = &[(0x20, 3), (0x41, 5), (0x42, 0x41), (0x7E, 0x20)];
    for encoding in ["", WIN_ANSI] {
        let font = truetype_font(
            &format!("/BaseFont /ZapfHumanist601BT-Roman {encoding}"),
            &[(3, 1, letters)],
        );
        // The program has no glyph for code 0x48, so the chart stays the last resort.
        assert_codes(&font, &[(0x20, " "), (0x41, "A"), (0x48, "★")]);
    }
    let standard = truetype_font("/BaseFont /ABCDEF+ZapfDingbats", &[(3, 1, letters)]);
    assert_codes(&standard, &[(0x20, " "), (0x41, "✡")]);

    // Glyph 0xB8 is a diamond. Only a cmap for the codes says that code 0xB8 draws it.
    let unicode: &[(u16, u16)] = &[(DIAMOND, 0xB8)];
    let coincidence = truetype_font("/BaseFont /Geosymbol", &[(3, 1, unicode)]);
    assert_codes(&coincidence, &[(0xB8, "÷"), (0x61, "α")]);
    for (platform, encoding, code) in [(1, 0, 0xB8), (3, 0, 0xF0B8)] {
        let subtables = [(platform, encoding, &[(code, 0xB8)][..]), (3, 1, unicode)];
        let proven = truetype_font("/BaseFont /Geosymbol", &subtables);
        assert_codes(&proven, &[(0xB8, "◆"), (0x61, "α")]);
    }
}

/// Neither a symbol cmap nor private use characters say what the glyphs are.
#[test]
fn a_cmap_without_characters_leaves_the_chart() {
    for subtables in [
        &[(3, 0, &[(0xF0B8, 0xB8)][..])][..],
        &[(3, 1, &[(0xF0B8, 0xB8)])],
        &[(1, 0, &[(0xB8, 5)]), (3, 1, &[(0xF0B8, 5)])],
    ] {
        let font = truetype_font("/BaseFont /Geosymbol", subtables);
        assert_codes(&font, &[(0xB8, "÷")]);
    }
    // Only a format 12 cmap has the characters above U+FFFF.
    let known = |character: char| {
        let words = |values: &[u32]| values.iter().flat_map(|value| value.to_be_bytes()).collect::<Vec<u8>>();
        let code = character.into();
        let header = words(&[0x0001_0000, 0x0001_0010, 0, 0x636D_6170, 0, 28, 40]);
        let table = words(&[1, 0x0003_000A, 12, 0x000C_0000, 28, 0, 1, code, code, 5]);
        known_character(&TrueTypeCMap::from_font_data(&[header, table].concat()).unwrap(), 5)
    };
    for private_use in [0xE000, 0xF8FF, 0xF_0000, 0xF_FFFD, 0x10_0000, 0x10_FFFD] {
        assert_eq!(known(char::from_u32(private_use).unwrap()), None, "U+{private_use:04X}");
    }
    assert_eq!(known('🗹').as_deref(), Some("🗹"));
}

/// U+F8EB is private use as well, but it stands for a piece of a bracket.
#[test]
fn a_bracket_piece_is_known_by_its_private_use_character() {
    let subtables: &[TrueTypeTestSubtable<'_>] = &[(3, 0, &[(0xF0B8, 5)]), (3, 1, &[(0xF8EB, 5)])];
    let font = truetype_font("/BaseFont /Geosymbol", subtables);
    assert_codes(&font, &[(0xB8, "⎛")]);
}

/// An explicit base encoding takes the place of the program's encoding in [`FontInfo::encoding`], but
/// the program still says what its codes draw.
#[test]
fn the_glyph_names_of_a_type1_program_come_before_the_chart() {
    let program = type1_program(&[(68, "Psi"), (69, "Theta")]);
    for encoding in [
        "",
        WIN_ANSI,
        "/Encoding << /BaseEncoding /WinAnsiEncoding >>",
        "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [69 /Xi] >>",
    ] {
        let font = type1_font(&format!("/BaseFont /Symbol-Geometric {encoding}"), &program);
        let differences = encoding.contains("/Xi");
        assert_codes(
            &font,
            &[(68, "Ψ"), (69, if differences { "Ξ" } else { "Θ" }), (70, "Φ")],
        );
        let standard = type1_font(&format!("/BaseFont /Symbol {encoding}"), &program);
        assert_codes(&standard, &[(68, "Δ")]);
    }

    let standard_encoding = "%!PS-AdobeFont-1.0: Foo 1.0\n/Encoding StandardEncoding def\n";
    let font = type1_font("/BaseFont /ZapfHumanist601BT-Roman", standard_encoding);
    assert_codes(&font, &[(0x41, "A"), (0xAE, "fi")]);
}

#[test]
fn tex_math_glyphs_follow_their_names_and_explicit_unicode() {
    let program = type1_program(&[
        (65, "radicalbig"),
        (88, "summationdisplay"),
        (112, "integraldisplay"),
        (90, "zzUnknown"),
    ]);
    let font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    assert_codes(&font, &[(65, "√"), (88, "∑"), (112, "∫"), (90, "�")]);

    let mut explicit_map = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    explicit_map.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));
    assert_codes(&explicit_map, &[(65, "Z"), (88, "∑"), (112, "∫"), (90, "�")]);
}

#[test]
fn tex_tall_radical_uses_the_named_glyph_when_tounicode_omits_its_slot() {
    let program = type1_program(&[
        (0x41, "radicalbigg"),
        (0x70, "radicalbig"),
        (0x72, "radicalbigg"),
        (0x73, "zzUnknown"),
    ]);
    let mut font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    font.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));
    assert_codes(&font, &[(0x41, "Z"), (0x70, "√"), (0x73, "�")]);
    assert_codes(&font, &[(0x72, "√")]);
}

#[test]
fn tex_sized_delimiters_keep_their_unicode_without_tounicode() {
    let names = [
        ("parenleftbig", "("),
        ("parenleftBig", "("),
        ("parenleftbigg", "("),
        ("parenleftBigg", "("),
        ("parenrightbig", ")"),
        ("parenrightBig", ")"),
        ("parenrightbigg", ")"),
        ("parenrightBigg", ")"),
        ("bracketleftbig", "["),
        ("bracketleftBig", "["),
        ("bracketleftbigg", "["),
        ("bracketleftBigg", "["),
        ("bracketrightbig", "]"),
        ("bracketrightBig", "]"),
        ("bracketrightbigg", "]"),
        ("bracketrightBigg", "]"),
        ("braceleftbig", "{"),
        ("braceleftBig", "{"),
        ("braceleftbigg", "{"),
        ("braceleftBigg", "{"),
        ("bracerightbig", "}"),
        ("bracerightBig", "}"),
        ("bracerightbigg", "}"),
        ("bracerightBigg", "}"),
    ];
    let mappings = names
        .iter()
        .enumerate()
        .map(|(index, (name, _))| (0x41 + index as u8, *name))
        .collect::<Vec<_>>();
    let program = type1_program(&mappings);
    let font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);

    for (index, (_, expected)) in names.iter().enumerate() {
        assert_codes(&font, &[(0x41 + index as u32, *expected)]);
    }

    for (piece, expected) in [
        ("parenlefttp", Some('\u{F8EB}')),
        ("parenleftex", Some('\u{F8EC}')),
        ("parenleftbt", Some('\u{F8ED}')),
        ("parenrighttp", Some('\u{F8F6}')),
        ("parenrightex", Some('\u{F8F7}')),
        ("parenrightbt", Some('\u{F8F8}')),
        ("bracelefttp", Some('\u{F8F1}')),
        ("braceleftex", None),
        ("braceleftbt", Some('\u{F8F3}')),
        ("bracerighttp", Some('\u{F8FC}')),
        ("bracerightex", None),
        ("bracerightbt", Some('\u{F8FE}')),
    ] {
        assert_eq!(glyph_name_to_unicode(piece), expected, "{piece}");
    }
    assert_eq!(glyph_name_to_unicode("zzPrivate"), None);
    assert_codes(
        &type1_font("/BaseFont /ABCDEF+CMEX10", &type1_program(&[(0x49, "zzPrivate")])),
        &[(0x49, "�")],
    );
}

#[test]
fn explicit_tounicode_still_overrides_a_sized_delimiter_name() {
    let program = type1_program(&[(0x41, "parenleftbigg"), (0x50, "braceleftBigg")]);
    let mut font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    font.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));

    assert_codes(&font, &[(0x41, "Z"), (0x50, "{")]);
}

#[test]
#[ignore = "manual scalar receipt for the pinned public p458 fixture"]
fn report_p458_native_cmex_delimiter_locations() {
    use sha2::{Digest, Sha256};

    // The full public-page digest is pinned in xberg's regression_pages.sha256 manifest.
    const PDF_SHA256: [u8; 32] = hex_literal::hex!("f073871cd757fe2c2e29b4da24f1d92c42bd3ded897653d39e6f10791a8f90f0");
    let path = std::env::var_os("XBERG_P458_FIXTURE").expect("set XBERG_P458_FIXTURE to the pinned public PDF");
    let bytes = std::fs::read(path).expect("read the pinned public PDF");
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    assert_eq!(digest, PDF_SHA256);
    let pdf_sha256: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();

    let document = crate::document::PdfDocument::from_bytes(bytes).expect("parse the pinned public PDF");
    assert_eq!(document.page_count().expect("page count"), 1);
    let chars = document.extract_chars(0).expect("extract native page characters");
    let cmex_chars = chars
        .iter()
        .filter(|character| character.font_name.as_str().ends_with("CMEX10"))
        .collect::<Vec<_>>();
    assert!(!cmex_chars.is_empty(), "the pinned page uses its TeX extension font");

    let mut cmex_targets = 0;
    let mut other_font_delimiters = [0; 6];
    for (index, character) in chars.iter().enumerate() {
        let (category, delimiter_index) = match character.char {
            '(' => ("left_paren", Some(0)),
            ')' => ("right_paren", Some(1)),
            '[' => ("left_bracket", Some(2)),
            ']' => ("right_bracket", Some(3)),
            '{' => ("left_brace", Some(4)),
            '}' => ("right_brace", Some(5)),
            '\u{FFFD}' => ("unmapped", None),
            _ => continue,
        };
        let is_cmex = character.font_name.as_str().ends_with("CMEX10");
        if is_cmex {
            cmex_targets += 1;
        } else if let Some(delimiter_index) = delimiter_index {
            other_font_delimiters[delimiter_index] += 1;
            continue;
        } else {
            continue;
        }
        println!(
            "p458-native-glyph font=CMEX10 category={category} char_index={index} size_mpt={} bbox_mpt={},{},{},{}",
            (character.font_size * 1000.0).round() as i64,
            (character.bbox.x * 1000.0).round() as i64,
            (character.bbox.y * 1000.0).round() as i64,
            (character.bbox.width * 1000.0).round() as i64,
            (character.bbox.height * 1000.0).round() as i64,
        );
    }
    println!(
        "p458-native-summary pdf_sha256={pdf_sha256} pages=1 cmex10_chars={} cmex10_target_chars={cmex_targets} other_left_paren={} other_right_paren={} other_left_bracket={} other_right_bracket={} other_left_brace={} other_right_brace={}",
        cmex_chars.len(),
        other_font_delimiters[0],
        other_font_delimiters[1],
        other_font_delimiters[2],
        other_font_delimiters[3],
        other_font_delimiters[4],
        other_font_delimiters[5],
    );
}

#[test]
fn tex_text_summation_uses_the_glyph_name_unless_tounicode_maps_the_code() {
    let program = type1_program(&[(0x41, "summationtext"), (0x50, "summationtext")]);
    let mut font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    font.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));
    assert_codes(&font, &[(0x41, "Z"), (0x50, "∑")]);
}

#[test]
fn tex_angle_bracket_glyph_names_keep_their_unicode_without_tounicode() {
    let program = type1_program(&[
        (65, "angbracketleft"),
        (66, "angbracketright"),
        (67, "langle"),
        (68, "rangle"),
        (69, "zzUnknown"),
    ]);
    let font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    assert_codes(&font, &[(67, "⟨"), (68, "⟩"), (69, "�")]);

    let mut explicit_map = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    explicit_map.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));
    assert_codes(&explicit_map, &[(65, "Z")]);

    assert_codes(&font, &[(65, "⟨"), (66, "⟩")]);
}

#[test]
fn tex_product_glyph_names_keep_the_operator_without_tounicode() {
    let program = type1_program(&[
        (65, "producttext"),
        (66, "productdisplay"),
        (67, "product"),
        (68, "zzUnknown"),
    ]);
    let font = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    assert_codes(&font, &[(67, "∏"), (68, "�")]);

    let mut explicit_map = type1_font("/BaseFont /ABCDEF+CMEX10", &program);
    explicit_map.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));
    assert_codes(&explicit_map, &[(65, "Z")]);

    assert_codes(&font, &[(65, "∏"), (66, "∏")]);
}

/// The public algebra fixture draws `lscript` at Type 1 CMMI code 96 on page 1524 (#5994).
#[test]
fn tex_script_ell_uses_the_named_glyph_when_tounicode_omits_its_slot() {
    let program = type1_program(&[(65, "lscript"), (96, "lscript"), (97, "lsquare"), (98, "zzUnknown")]);
    let mut font = type1_font("/BaseFont /ABCDEF+CMMI12", &program);
    font.to_unicode = Some(LazyCMap::new(make_tounicode_single_z()));

    assert_codes(&font, &[(65, "Z"), (97, "ℓ"), (98, "�")]);
    assert_codes(&font, &[(96, "ℓ")]);
}

/// The glyphs are `A` on code 65 and `H` on code 1.
#[test]
fn the_glyph_names_of_a_type1c_program_come_before_the_chart() {
    let glyphs = [(65, 34), (1, 41)];
    let font = type1c_font("/BaseFont /ABCDEF+ZapfHumanist601BT-Roman", &glyphs);
    assert_codes(&font, &[(0x41, "A"), (0x42, "✢")]);
    // The program doesn't encode code 0x48, but the PDF names a glyph that it has.
    let font = type1c_font(
        &format!("/BaseFont /ABCDEF+ZapfHumanist601BT-Roman {WIN_ANSI}"),
        &glyphs,
    );
    assert_codes(&font, &[(0x41, "A"), (0x48, "H"), (0x42, "✢")]);
    let standard = type1c_font("/BaseFont /ABCDEF+ZapfDingbats", &glyphs);
    assert_codes(&standard, &[(0x41, "✡"), (0x48, "★")]);
}

/// `fi` can be one glyph. Then the program has none for the two letters it is written with.
#[test]
fn a_ligature_of_the_encoding_is_found_in_the_program() {
    // String ID 34 is `A`, 35 is `B` and 109 is `fi`.
    let glyphs = [(0xAE, 35), (1, 109), (2, 34)];
    for (encoding, expected) in [
        ("", "B"),
        ("/Encoding /StandardEncoding", "fi"),
        ("/Encoding << /BaseEncoding /StandardEncoding >>", "fi"),
    ] {
        let font = type1c_font(&format!("/BaseFont /Symbol-Geometric {encoding}"), &glyphs);
        assert_codes(&font, &[(0xAE, expected)]);
    }
}

#[test]
fn explicit_unmappable_type1_slots_do_not_fall_back_to_the_chart() {
    for (vector, unspecified) in [
        ("StandardEncoding 256 array copy", "B"),
        ("256 array 0 1 255 {1 index exch /.notdef put} for", "Β"),
    ] {
        let program = format!(
            "%!PS-AdobeFont-1.0: Foo 1.0\n/Encoding {vector}\ndup 65 /Alpha put\ndup 67 /zzUnknown put\ndup 68 /.notdef put\nreadonly def\n"
        );
        for encoding in ["", "/Encoding /StandardEncoding"] {
            let font = type1_font(&format!("/BaseFont /Symbol-Geometric {encoding}"), &program);
            assert_codes(
                &font,
                &[(65, "Α"), (66, unspecified), (67, "\u{FFFD}"), (68, "\u{FFFD}")],
            );
            if vector.starts_with("StandardEncoding") {
                assert_codes(&font, &[(0xAE, "fi")]);
            }
        }
    }
}

#[test]
fn explicit_unmappable_cff_slots_do_not_fall_back_to_the_chart() {
    let program = cff_program_with_name(&[(65, 34), (67, 391), (68, 0)], Some("zzUnknown"));
    let font = symbolic_font(
        "/Subtype /Type1 /BaseFont /Symbol-Geometric",
        "FontFile3",
        "/Subtype /Type1C",
        &program,
    );
    // Code 66 is unassigned; codes 67 and 68 explicitly name an unknown glyph and .notdef.
    assert_codes(&font, &[(65, "A"), (66, "Β"), (67, "\u{FFFD}"), (68, "\u{FFFD}")]);
}

/// A text font can have such a name too. Where the PDF names its encoding and the program has the
/// glyph, that character is drawn, even if the program's own encoding has another one on the code.
#[test]
fn an_encoding_of_the_pdf_counts_if_the_program_has_the_glyph() {
    let e_acute = 0xE9;
    for (encoding, expected) in [("", "Ø"), (WIN_ANSI, "é")] {
        let base = format!("/BaseFont /ZapfHumanist601BT-Roman {encoding}");
        // The Mac cmap gives the code to glyph 7, which is `Ø`.
        let subtables: &[TrueTypeTestSubtable<'_>] = &[(1, 0, &[(e_acute, 7)]), (3, 1, &[(0xD8, 7), (0xE9, 8)])];
        assert_codes(&truetype_font(&base, subtables), &[(e_acute.into(), expected)]);
        // String ID 141 is `Oslash` and 207 is `eacute`.
        let type1c = type1c_font(&base, &[(0xE9, 141), (1, 207)]);
        assert_codes(&type1c, &[(e_acute.into(), expected)]);
        let vector = type1_program(&[(0xE9, "Oslash"), (1, "eacute")]);
        assert_codes(&type1_font(&base, &vector), &[(e_acute.into(), expected)]);
        let standard = "%!PS-AdobeFont-1.0: Foo 1.0\n/Encoding StandardEncoding def\n";
        assert_codes(&type1_font(&base, standard), &[(e_acute.into(), expected)]);
    }
}

/// A symbolic TrueType font with a symbol cmap ignores the `/Encoding`, except for the names in
/// `/Differences`.
#[test]
fn a_symbol_cmap_comes_before_the_encoding_of_the_pdf() {
    // Glyph 7 is `Alpha` and glyph 8 is `A`.
    let unicode: &[(u16, u16)] = &[(0x41, 8), (0x391, 7)];
    for (encoding, expected) in [
        ("", "Α"),
        (WIN_ANSI, "Α"),
        ("/Encoding << /BaseEncoding /WinAnsiEncoding >>", "Α"),
        (
            "/Encoding << /BaseEncoding /WinAnsiEncoding /Differences [65 /Beta] >>",
            "Β",
        ),
    ] {
        let base = format!("/BaseFont /Geosymbol {encoding}");
        let font = truetype_font(&base, &[(3, 0, &[(0xF041, 7)]), (3, 1, unicode)]);
        assert_codes(&font, &[(0x41, expected)]);
    }
}

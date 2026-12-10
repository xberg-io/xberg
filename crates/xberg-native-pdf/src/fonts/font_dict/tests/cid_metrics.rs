use super::*;

#[test]
fn tex_font_name_weight_outranks_an_inflated_stem_v() {
    assert_eq!(weight_of("HOMXWT+CMR10", 151.0), FontWeight::Normal);
    assert_eq!(weight_of("KIHRQD+CMTI10", 128.0), FontWeight::Normal);
    assert_eq!(weight_of("RHNBIM+SFRM0800", 168.0), FontWeight::Normal);
    assert_eq!(weight_of("QBMQPJ+CMSY10", 141.0), FontWeight::Normal);
    assert_eq!(weight_of("MSBM10", 111.0), FontWeight::Normal);
    assert_eq!(weight_of("CMBR10", 140.0), FontWeight::Normal);
}

#[test]
fn tex_font_name_weight_marks_bold_shapes_bold_whatever_the_stem_v() {
    assert_eq!(weight_of("EUOZWH+CMBX12", 109.0), FontWeight::Bold);
    assert_eq!(weight_of("CMB10", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("CMMIB10", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("CMSSBX10", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("SFBX1200", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("EUFB10", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("CMBRBX10", 60.0), FontWeight::Bold);
}

#[test]
fn tex_font_name_weight_ignores_names_outside_the_scheme() {
    assert_eq!(weight_of("CMR10X", 151.0), FontWeight::Bold);
    assert_eq!(weight_of("LMRoman10", 151.0), FontWeight::Bold);
    assert_eq!(weight_of("Calibri", 186.0), FontWeight::Bold);
}

#[test]
fn regular_style_suffix_outranks_an_inflated_stem_v() {
    assert_eq!(weight_of("Arial-ItalicMT", 129.9), FontWeight::Normal);
    assert_eq!(weight_of("TimesNewRomanPS-ItalicMT", 141.0), FontWeight::Normal);
    assert_eq!(weight_of("ABCDEF+SourceSansPro-Regular", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("NimbusRomNo9L-Regu-Slant_167", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("Arial,Italic", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("Arial-BoldItalicMT", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("NimbusRomNo9L-Medi", 140.0), FontWeight::Bold);
    assert_eq!(weight_of("Times-Roman", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("Helvetica-Oblique", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("SourceSansPro-It", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("lmroman10-regular", 140.0), FontWeight::Normal);
}

#[test]
fn advent_bold_style_extension_marks_a_zero_stem_v_face_bold() {
    assert_eq!(weight_of("GLCEJD+AdvOT3b30f6db.B", 0.0), FontWeight::Bold);
    assert_eq!(weight_of("IHEPFJ+AdvOT8b40f9c2.B+03", 0.0), FontWeight::Bold);
    assert_eq!(weight_of("AdvOT3b30f6db.BI", 0.0), FontWeight::Bold);
    assert_eq!(weight_of("GLCFJE+AdvOTf0bf83d5.I", 0.0), FontWeight::Normal);
    assert_eq!(weight_of("GLCEJE+AdvOT46dcae81", 0.0), FontWeight::Normal);
    assert_eq!(weight_of("GLCFKG+AdvOTa9103878+20", 0.0), FontWeight::Normal);
    assert_eq!(weight_of(".B", 0.0), FontWeight::Normal);
}

#[test]
fn abbreviated_weight_beside_a_regular_style_leaves_weight_to_stem_v() {
    assert_eq!(weight_of("Bookman-Demi-Italic", 140.0), FontWeight::Bold);
    assert_eq!(weight_of("Foo-Bd-It", 140.0), FontWeight::Bold);
    assert_eq!(weight_of("Foo-Blk-Roman", 140.0), FontWeight::Bold);
    assert_eq!(weight_of("Foo-Sb-It", 140.0), FontWeight::Bold);
    assert_eq!(weight_of("Foo-Md-Italic", 140.0), FontWeight::Bold);
    assert_eq!(weight_of("Foo-XB-Oblique", 140.0), FontWeight::Bold);
}

#[test]
fn tex_font_name_weight_reads_ec_and_sans_shape_codes() {
    assert_eq!(weight_of("ECRM1000", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("TCRM1000", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("SFSS1000", 140.0), FontWeight::Normal);
    assert_eq!(weight_of("ECBX1200", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("SFSX1000", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("ECRB1000", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("SFRB1000", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("ECXC1000", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("SFXC1000", 60.0), FontWeight::Bold);
    assert_eq!(weight_of("CMSSDC10", 60.0), FontWeight::Bold);
}

/// Test CIDToGIDMap Identity mapping
/// Per PDF Spec ISO 32000-1:2008, Section 9.7.4.2
#[test]
fn test_cid_to_gid_identity() {
    let identity_map = CIDToGIDMap::Identity;

    assert_eq!(identity_map.get_gid(0), 0);
    assert_eq!(identity_map.get_gid(100), 100);
    assert_eq!(identity_map.get_gid(0xFFFF), 0xFFFF);
}

/// Test CIDToGIDMap Explicit mapping
/// Verifies that explicit GID arrays are looked up correctly
#[test]
fn test_cid_to_gid_explicit() {
    let gid_array = vec![10, 20, 30];
    let explicit_map = CIDToGIDMap::Explicit(gid_array);

    assert_eq!(explicit_map.get_gid(0), 10);
    assert_eq!(explicit_map.get_gid(1), 20);
    assert_eq!(explicit_map.get_gid(2), 30);

    assert_eq!(explicit_map.get_gid(3), 3);
    assert_eq!(explicit_map.get_gid(100), 100);
}

#[test]
fn test_gid_to_glyph_name_ascii_range() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x20), Some("space"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x41), Some("A"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x61), Some("a"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x30), Some("zero"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x7E), Some("asciitilde"));
}

#[test]
fn test_gid_to_glyph_name_windows1252_symbols() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x80), Some("euro"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x83), Some("florin"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x85), Some("ellipsis"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x8C), Some("OE"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x9C), Some("oe"));

    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x8A), Some("Scaron"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x9A), Some("scaron"));

    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x91), Some("quoteleft"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x92), Some("quoteright"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x93), Some("quotedblleft"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x94), Some("quotedblright"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x96), Some("endash"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x97), Some("emdash"));
}

#[test]
fn test_gid_to_glyph_name_latin1_supplement() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xA2), Some("cent"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xA3), Some("sterling"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xA4), Some("currency"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xA5), Some("yen"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xA9), Some("copyright"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xAE), Some("registered"));

    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xB0), Some("degree"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xB1), Some("plusminus"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xD7), Some("multiply"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xF7), Some("divide"));
}

#[test]
fn test_gid_to_glyph_name_uppercase_accented() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC0), Some("Agrave"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC1), Some("Aacute"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC2), Some("Acircumflex"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC3), Some("Atilde"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC4), Some("Adieresis"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC5), Some("Aring"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC6), Some("AE"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xC7), Some("Ccedilla"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xD1), Some("Ntilde"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xD6), Some("Odieresis"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xDC), Some("Udieresis"));
}

#[test]
fn test_gid_to_glyph_name_lowercase_accented() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE0), Some("agrave"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE1), Some("aacute"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE2), Some("acircumflex"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE3), Some("atilde"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE4), Some("adieresis"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE5), Some("aring"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE6), Some("ae"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xE7), Some("ccedilla"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xF1), Some("ntilde"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xF6), Some("odieresis"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xFC), Some("udieresis"));
}

#[test]
fn test_gid_to_glyph_name_special_characters() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xAA), Some("ordfeminine"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xBA), Some("ordmasculine"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xB2), Some("twosuperior"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xB3), Some("threesuperior"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xB9), Some("onesuperior"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xBC), Some("onequarter"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xBD), Some("onehalf"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xBE), Some("threequarters"));
}

#[test]
fn test_gid_to_glyph_name_undefined_codes() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x81), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x8D), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x8F), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x90), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x9D), None);
}

#[test]
fn test_gid_to_glyph_name_out_of_range() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x100), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x1000), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xFFFF), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x0000), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x0001), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x001F), None);
}

#[test]
fn test_agl_fallback_euro_sign() {
    // Test that CID 0x80 (Euro sign) maps through AGL correctly
    // This is a real-world case: Type0 fonts without ToUnicode often need Euro mapping
    // ~keep
    let glyph_name = FontInfo::gid_to_standard_glyph_name(0x80).expect("0x80 should map to euro");
    assert_eq!(glyph_name, "euro");

    assert!(ADOBE_GLYPH_LIST.get(glyph_name).is_some());

    if let Some(&unicode_char) = ADOBE_GLYPH_LIST.get(glyph_name) {
        assert_eq!(unicode_char as u32, 0x20AC);
    }
}

#[test]
fn test_agl_fallback_extended_latin_coverage() {
    let test_cases = vec![
        (0x80, "euro", 0x20AC),
        (0x82, "quotesinglbase", 0x201A),
        (0x83, "florin", 0x0192),
        (0x84, "quotedblbase", 0x201E),
        (0x85, "ellipsis", 0x2026),
        (0xA9, "copyright", 0x00A9), // Copyright
        (0xAE, "registered", 0x00AE),
        (0xB0, "degree", 0x00B0),
        (0xC1, "Aacute", 0x00C1),
        (0xE1, "aacute", 0x00E1),
    ];

    for (gid, expected_glyph, expected_unicode) in test_cases {
        let glyph_name = FontInfo::gid_to_standard_glyph_name(gid as u16)
            .unwrap_or_else(|| panic!("GID 0x{:02X} should map to a glyph name", gid));
        assert_eq!(glyph_name, expected_glyph);

        if let Some(&unicode_char) = ADOBE_GLYPH_LIST.get(glyph_name) {
            assert_eq!(unicode_char as u32, expected_unicode);
        } else {
            panic!("Glyph '{}' should exist in Adobe Glyph List", glyph_name);
        }
    }
}

#[test]
fn test_agl_fallback_priority_integration() {
    // Integration test: Verify AGL fallback would activate for unmapped Type0 CIDs
    // This simulates the Priority 5 fallback in char_to_unicode()
    //
    // Scenario:
    // 1. Type0 font with Identity-H CMap
    // 2. No ToUnicode CMap
    // 3. No TrueType cmap
    // 4. CID 0xC1 (Á - A with acute accent) - common in Spanish/French documents
    //
    // Expected: CID 0xC1 -> GID 0xC1 -> "Aacute" -> U+00C1 ~keep

    let glyph_name = FontInfo::gid_to_standard_glyph_name(0xC1).expect("GID 0xC1 should map to Aacute");
    assert_eq!(glyph_name, "Aacute");

    assert!(ADOBE_GLYPH_LIST.get("Aacute").is_some());

    if let Some(&unicode_char) = ADOBE_GLYPH_LIST.get("Aacute") {
        let result = unicode_char.to_string();
        assert_eq!(unicode_char as u32, 0x00C1);
        assert!(!result.is_empty());
    }
}

#[test]
fn test_get_glyph_width_uses_cid_widths() {
    let mut cid_widths = HashMap::new();
    cid_widths.insert(1u16, 500.0f32);
    cid_widths.insert(2u16, 600.0f32);
    cid_widths.insert(3u16, 700.0f32);

    let font = FontInfo {
        base_font: "CIDFont".to_string(),
        subtype: "Type0".to_string(),
        encoding: Encoding::Identity,
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: None,
        ascent: 0.95,
        descent: -0.35,
        embedded_font_data: None,
        truetype_cmap: std::sync::OnceLock::new(),
        embedded_glyph_names: std::sync::OnceLock::new(),
        is_truetype_font: false,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 1000.0,
        cid_to_gid_map: None,
        cid_system_info: None,
        cid_font_type: None,
        cid_widths: Some(cid_widths),
        cid_default_width: 1000.0,
        has_explicit_dw: false,
        cff_gid_map: None,
        cff_cid_to_gid: None,
        multi_char_map: HashMap::new(),
        byte_to_char_table: std::sync::OnceLock::new(),
        type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        byte_to_width_table: std::sync::OnceLock::new(),
        weight_memo: std::sync::OnceLock::new(),
        italic_memo: std::sync::OnceLock::new(),
        std14_memo: std::sync::OnceLock::new(),
        diff_glyph_names: std::collections::HashMap::new(),
        wmode: 0,
        cid_vertical_metrics: None,
        cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
        cjk_substitution: None,
        has_explicit_base_encoding: false,
        embedded_cid_map: None,
    };

    assert_eq!(font.get_glyph_width(1), 500.0);
    assert_eq!(font.get_glyph_width(2), 600.0);
    assert_eq!(font.get_glyph_width(3), 700.0);

    assert_eq!(font.get_glyph_width(100), 1000.0);
}

#[test]
fn test_get_glyph_width_cid_default_width() {
    let mut cid_widths = HashMap::new();
    cid_widths.insert(1u16, 500.0f32);

    let font = FontInfo {
        base_font: "CIDFont".to_string(),
        subtype: "Type0".to_string(),
        encoding: Encoding::Identity,
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: None,
        ascent: 0.95,
        descent: -0.35,
        embedded_font_data: None,
        truetype_cmap: std::sync::OnceLock::new(),
        embedded_glyph_names: std::sync::OnceLock::new(),
        is_truetype_font: false,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 500.0,
        cid_to_gid_map: None,
        cid_system_info: None,
        cid_font_type: None,
        cid_widths: Some(cid_widths),
        cid_default_width: 800.0,
        has_explicit_dw: true,
        cff_gid_map: None,
        cff_cid_to_gid: None,
        multi_char_map: HashMap::new(),
        byte_to_char_table: std::sync::OnceLock::new(),
        type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        byte_to_width_table: std::sync::OnceLock::new(),
        weight_memo: std::sync::OnceLock::new(),
        italic_memo: std::sync::OnceLock::new(),
        std14_memo: std::sync::OnceLock::new(),
        diff_glyph_names: std::collections::HashMap::new(),
        wmode: 0,
        cid_vertical_metrics: None,
        cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
        cjk_substitution: None,
        has_explicit_base_encoding: false,
        embedded_cid_map: None,
    };

    assert_eq!(font.get_glyph_width(1), 500.0);

    // Other CIDs use cid_default_width (not default_width) when has_explicit_dw=true
    // ~keep
    assert_eq!(font.get_glyph_width(2), 800.0);
    assert_eq!(font.get_glyph_width(999), 800.0);
}

#[test]
fn test_get_glyph_width_no_cid_widths_uses_default() {
    let font = FontInfo {
        base_font: "SimpleFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: None,
        ascent: 0.95,
        descent: -0.35,
        embedded_font_data: None,
        truetype_cmap: std::sync::OnceLock::new(),
        embedded_glyph_names: std::sync::OnceLock::new(),
        is_truetype_font: false,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 600.0,
        cid_to_gid_map: None,
        cid_system_info: None,
        cid_font_type: None,
        cid_widths: None,
        cid_default_width: 1000.0,
        has_explicit_dw: false,
        cff_gid_map: None,
        cff_cid_to_gid: None,
        multi_char_map: HashMap::new(),
        byte_to_char_table: std::sync::OnceLock::new(),
        type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        byte_to_width_table: std::sync::OnceLock::new(),
        weight_memo: std::sync::OnceLock::new(),
        italic_memo: std::sync::OnceLock::new(),
        std14_memo: std::sync::OnceLock::new(),
        diff_glyph_names: std::collections::HashMap::new(),
        wmode: 0,
        cid_vertical_metrics: None,
        cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
        cjk_substitution: None,
        has_explicit_base_encoding: false,
        embedded_cid_map: None,
    };

    assert_eq!(font.get_glyph_width(1), 600.0);
    assert_eq!(font.get_glyph_width(65), 600.0);
}

#[test]
fn test_cid_widths_large_range() {
    let mut cid_widths = HashMap::new();
    for cid in 1u16..=100 {
        cid_widths.insert(cid, 1000.0f32);
    }
    cid_widths.insert(200, 500.0);
    cid_widths.insert(201, 600.0);

    let font = FontInfo {
        base_font: "CJKFont".to_string(),
        subtype: "Type0".to_string(),
        encoding: Encoding::Identity,
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: None,
        ascent: 0.95,
        descent: -0.35,
        embedded_font_data: None,
        truetype_cmap: std::sync::OnceLock::new(),
        embedded_glyph_names: std::sync::OnceLock::new(),
        is_truetype_font: false,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 500.0,
        cid_to_gid_map: None,
        cid_system_info: Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Japan1".to_string(),
            supplement: 4,
        }),
        cid_font_type: Some("CIDFontType2".to_string()),
        cid_widths: Some(cid_widths),
        cid_default_width: 1000.0,
        has_explicit_dw: false,
        cff_gid_map: None,
        cff_cid_to_gid: None,
        multi_char_map: HashMap::new(),
        byte_to_char_table: std::sync::OnceLock::new(),
        type0_unicode_memo: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        byte_to_width_table: std::sync::OnceLock::new(),
        weight_memo: std::sync::OnceLock::new(),
        italic_memo: std::sync::OnceLock::new(),
        std14_memo: std::sync::OnceLock::new(),
        diff_glyph_names: std::collections::HashMap::new(),
        wmode: 0,
        cid_vertical_metrics: None,
        cid_default_vertical_metrics: VerticalMetrics::SPEC_DEFAULT,
        cjk_substitution: None,
        has_explicit_base_encoding: false,
        embedded_cid_map: None,
    };

    assert_eq!(font.get_glyph_width(1), 1000.0);
    assert_eq!(font.get_glyph_width(50), 1000.0);
    assert_eq!(font.get_glyph_width(100), 1000.0);

    assert_eq!(font.get_glyph_width(200), 500.0);
    assert_eq!(font.get_glyph_width(201), 600.0);

    // F15 fix: has_explicit_dw=false → fall back to default_width (500.0), not cid_default_width.
    // When /DW is not explicit in the PDF, we cannot trust cid_default_width as authoritative.
    // ~keep
    assert_eq!(font.get_glyph_width(300), 500.0);
}

// The critical case: a Type0 / Identity-ordered subset with no ToUnicode
// and no embedded cmap severs every path to Unicode → Fallback. ~keep
#[test]
fn best_mapping_provenance_fallback_on_severed_identity_type0() {
    let f = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Identity-H".to_string());
        f.cid_system_info = Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Identity".to_string(),
            supplement: 0,
        });
        f.to_unicode = None;
    });
    assert_eq!(f.best_mapping_provenance(), crate::fonts::MappingProvenance::Fallback);
}

#[test]
fn best_mapping_provenance_fallback_type0_without_cidsysteminfo() {
    let f = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Identity-H".to_string());
        f.cid_system_info = None;
        f.to_unicode = None;
    });
    assert_eq!(f.best_mapping_provenance(), crate::fonts::MappingProvenance::Fallback);
}

#[test]
fn best_mapping_provenance_predefined_for_known_collection() {
    let f = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.cid_system_info = Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Japan1".to_string(),
            supplement: 6,
        });
    });
    assert_eq!(
        f.best_mapping_provenance(),
        crate::fonts::MappingProvenance::PredefinedCMap
    );
}

#[test]
fn best_mapping_provenance_encoding_for_simple_font() {
    let f = make_font(|_| {});
    assert_eq!(
        f.best_mapping_provenance(),
        crate::fonts::MappingProvenance::EncodingName
    );
}

// GH#1782: a Type 3 font's /Differences glyph names identify CharProcs
// procedures (e.g. "g02"), not Adobe Glyph List entries — they carry no
// Unicode meaning. Without a ToUnicode CMap such a font has no mapping
// path at all, and its text must be judged Fallback (fabricated), not
// EncodingName (implying it is safely recoverable). ~keep
#[test]
fn best_mapping_provenance_fallback_for_type3_with_procedural_glyph_names() {
    let f = make_font(|f| {
        f.subtype = "Type3".to_string();
        f.to_unicode = None;
        f.diff_glyph_names = std::collections::HashMap::from([
            (2u8, "g02".to_string()),
            (3u8, "g03".to_string()),
            (4u8, "g04".to_string()),
        ]);
    });
    assert_eq!(f.best_mapping_provenance(), crate::fonts::MappingProvenance::Fallback);
}

#[test]
fn type3_d1_only_procedure_maps_to_space_but_painted_procedure_does_not() {
    let doc = minimal_pdf_doc();
    let stream = |data: &'static [u8]| Object::Stream {
        dict: HashMap::new(),
        data: bytes::Bytes::from_static(data),
    };
    let font_dict = HashMap::from([(
        "CharProcs".to_string(),
        Object::Dictionary(HashMap::from([
            ("g02".to_string(), stream(b"27.78 0 0 -80 27.78 20 d1")),
            ("g03".to_string(), stream(b"33.3 0 0 -80 33.3 20 d1 0 0 10 10 re f")),
        ])),
    )]);
    let glyph_names = HashMap::from([(2, "g02".to_string()), (3, "g03".to_string())]);
    let mut encoding = Encoding::Custom(HashMap::new());

    FontInfo::map_blank_type3_charprocs(&font_dict, &doc, &glyph_names, &mut encoding);

    let Encoding::Custom(map) = encoding else {
        panic!("Type 3 mapping must remain custom");
    };
    assert_eq!(map.get(&2), Some(&' '));
    assert_eq!(map.get(&3), None);
}

#[test]
fn unmapped_type3_codes_get_extraction_markers_but_not_render_markers() {
    use crate::fonts::unicode_decode::{DecodePolicy, decode_text_to_unicode};

    let font = make_font(|font| {
        font.subtype = "Type3".to_string();
        font.encoding = Encoding::Custom(HashMap::new());
        font.to_unicode = None;
        font.diff_glyph_names = HashMap::from([(2, "g02".to_string()), (3, "g03".to_string())]);
    });
    let extraction = DecodePolicy {
        preserve_unmapped: false,
        decompose_ligatures: false,
        question_mark_for_invalid: true,
    };
    let rendering = DecodePolicy {
        question_mark_for_invalid: false,
        ..extraction
    };

    assert_eq!(decode_text_to_unicode(&[2, 3], Some(&font), extraction, None), "??");
    assert_eq!(decode_text_to_unicode(&[2, 3], Some(&font), rendering, None), "");
}

// Negative control: a Type 3 font whose /Differences glyph names ARE
// real AGL names (some author-built Type 3 fonts deliberately name
// procedures this way) keeps its mapping — must NOT be downgraded to
// Fallback just for being Type 3.
#[test]
fn best_mapping_provenance_encoding_for_type3_with_agl_glyph_names() {
    let f = make_font(|f| {
        f.subtype = "Type3".to_string();
        f.to_unicode = None;
        f.diff_glyph_names = std::collections::HashMap::from([
            (65u8, "A".to_string()),
            (66u8, "B".to_string()),
            (32u8, "space".to_string()),
        ]);
    });
    assert_eq!(
        f.best_mapping_provenance(),
        crate::fonts::MappingProvenance::EncodingName
    );
}

// A Type 3 font with no /Differences entries at all (empty map) must not
// be forced to Fallback by the new branch — it falls through to the
// pre-existing simple-font behavior unchanged.
#[test]
fn best_mapping_provenance_type3_with_no_differences_is_unaffected() {
    let f = make_font(|f| {
        f.subtype = "Type3".to_string();
        f.to_unicode = None;
        f.diff_glyph_names = std::collections::HashMap::new();
    });
    assert_eq!(
        f.best_mapping_provenance(),
        crate::fonts::MappingProvenance::EncodingName
    );
}

// =========================================================================
// get_space_glyph_width — the space advance drives the geometric word-gap
// threshold, so it must be a REAL space advance, never an arbitrary glyph.
// Regression guard for justified TJ words glued together. ~keep
// =========================================================================

#[test]
fn space_width_identity_type0_ignores_cid32_glyph() {
    // Under Identity-H, character code 0x20 maps to CID 32 — an
    // arbitrary font glyph (real repro: TimesNewRomanPSMT reports 563 units
    // ≈ 0.56 em), NOT the space. Trusting it as the space advance inflated
    // the word-gap threshold (0.75 × 0.56 em) so far that real ~0.25 em
    // justified word gaps were suppressed and adjacent words glued together
    // ("All rights reserved" -> "Allrightsreserved"). The reference must
    // fall back to the 0.25 em (250-unit) typographic default instead. ~keep
    let mut cid_widths = HashMap::new();
    cid_widths.insert(0x20_u16, 563.0);
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
        f.cid_widths = Some(cid_widths);
    });
    assert_eq!(
        font.get_space_glyph_width(),
        250.0,
        "Identity Type0 must not treat the CID-32 glyph width as the space advance"
    );
}

#[test]
fn space_width_identity_type0_without_cid32_defaults() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
        f.cid_widths = Some(HashMap::new());
    });
    assert_eq!(font.get_space_glyph_width(), 250.0);
}

#[test]
fn space_width_non_identity_type0_trusts_explicit_space_cid() {
    // A non-Identity predefined CMap can genuinely place the space at code
    // 0x20, so an explicit /W entry there is a real space advance and is
    // kept — only Identity encoding remaps 0x20 to an arbitrary CID. ~keep
    let mut cid_widths = HashMap::new();
    cid_widths.insert(0x20_u16, 280.0);
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Predefined-CMap".to_string());
        f.cid_widths = Some(cid_widths);
    });
    assert_eq!(font.get_space_glyph_width(), 280.0);
}

#[test]
fn space_width_simple_font_uses_explicit_widths_space() {
    let font = make_font(|f| {
        f.subtype = "Type1".to_string();
        f.first_char = Some(32);
        f.widths = Some(vec![260.0, 500.0, 500.0]);
    });
    assert_eq!(font.get_space_glyph_width(), 260.0);
}

#[test]
fn test_parse_cid_widths_array_format() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![
            Object::Integer(10),
            Object::Array(vec![Object::Integer(500), Object::Integer(600), Object::Integer(700)]),
        ]),
    );
    let widths = FontInfo::parse_cid_widths(&dict, "Test").unwrap();
    assert_eq!(widths.get(&10), Some(&500.0));
    assert_eq!(widths.get(&11), Some(&600.0));
    assert_eq!(widths.get(&12), Some(&700.0));
    assert_eq!(widths.get(&13), None);
}

#[test]
fn test_parse_cid_widths_range_format() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![Object::Integer(100), Object::Integer(105), Object::Integer(300)]),
    );
    let widths = FontInfo::parse_cid_widths(&dict, "Test").unwrap();
    for cid in 100..=105 {
        assert_eq!(widths.get(&cid), Some(&300.0), "CID {} should be 300", cid);
    }
    assert_eq!(widths.get(&106), None);
}

#[test]
fn test_parse_cid_widths_mixed_formats() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![
            Object::Integer(1),
            Object::Array(vec![Object::Integer(200), Object::Integer(300)]),
            Object::Integer(50),
            Object::Integer(52),
            Object::Integer(400),
        ]),
    );
    let widths = FontInfo::parse_cid_widths(&dict, "Test").unwrap();
    assert_eq!(widths.get(&1), Some(&200.0));
    assert_eq!(widths.get(&2), Some(&300.0));
    assert_eq!(widths.get(&50), Some(&400.0));
    assert_eq!(widths.get(&51), Some(&400.0));
    assert_eq!(widths.get(&52), Some(&400.0));
}

#[test]
fn test_parse_cid_widths_real_values() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![Object::Integer(5), Object::Array(vec![Object::Real(123.5)])]),
    );
    let widths = FontInfo::parse_cid_widths(&dict, "Test").unwrap();
    assert_eq!(widths.get(&5), Some(&123.5));
}

#[test]
fn test_parse_cid_widths_empty_array() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert("W".to_string(), Object::Array(vec![]));
    assert!(FontInfo::parse_cid_widths(&dict, "Test").is_none());
}

#[test]
fn test_parse_cid_widths_missing_w() {
    let dict: HashMap<String, Object> = HashMap::new();
    assert!(FontInfo::parse_cid_widths(&dict, "Test").is_none());
}

#[test]
fn test_parse_cid_widths_non_integer_start() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![
            Object::Name("bad".to_string()),
            Object::Integer(10),
            Object::Array(vec![Object::Integer(500)]),
        ]),
    );
    let widths = FontInfo::parse_cid_widths(&dict, "Test").unwrap();
    assert_eq!(widths.get(&10), Some(&500.0));
}

#[test]
fn test_parse_cid_widths_truncated_range() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![Object::Integer(10), Object::Integer(15)]),
    );
    assert!(FontInfo::parse_cid_widths(&dict, "Test").is_none());
}

#[test]
fn test_parse_cid_widths_unexpected_second_element() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![Object::Integer(10), Object::Name("bad".to_string())]),
    );
    assert!(FontInfo::parse_cid_widths(&dict, "Test").is_none());
}

#[test]
fn test_parse_cid_widths_range_with_bad_width() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(3),
            Object::Name("notanumber".to_string()),
        ]),
    );
    assert!(FontInfo::parse_cid_widths(&dict, "Test").is_none());
}

#[test]
fn test_parse_cid_widths_range_with_real_width() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W".to_string(),
        Object::Array(vec![Object::Integer(10), Object::Integer(12), Object::Real(750.5)]),
    );
    let widths = FontInfo::parse_cid_widths(&dict, "Test").unwrap();
    assert_eq!(widths.get(&10), Some(&750.5));
    assert_eq!(widths.get(&11), Some(&750.5));
    assert_eq!(widths.get(&12), Some(&750.5));
}

/// `/W2` Form A: `c [ w1y v_x v_y w1y v_x v_y … ]` assigns successive
/// triples to CIDs `c`, `c+1`, `c+2`, … Drives per-CID lookups for
/// vertical advance and vertical-origin offset on tategaki layouts.
#[test]
fn test_parse_w2_explicit_array_form() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(10),
            Object::Array(vec![
                Object::Integer(-880),
                Object::Integer(500),
                Object::Integer(900),
                Object::Integer(-1000),
                Object::Integer(520),
                Object::Integer(850),
            ]),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    assert_eq!(
        metrics.get(&10),
        Some(&VerticalMetrics {
            w1y: -880.0,
            v_x: 500.0,
            v_y: 900.0
        })
    );
    assert_eq!(
        metrics.get(&11),
        Some(&VerticalMetrics {
            w1y: -1000.0,
            v_x: 520.0,
            v_y: 850.0
        })
    );
    assert_eq!(metrics.get(&12), None);
}

/// `/W2` Form B: `c_first c_last w1y v_x v_y` assigns the same metrics
/// to every CID in the inclusive range.
#[test]
fn test_parse_w2_range_form() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(100),
            Object::Integer(102),
            Object::Integer(-1000),
            Object::Integer(500),
            Object::Integer(880),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    let expected = VerticalMetrics {
        w1y: -1000.0,
        v_x: 500.0,
        v_y: 880.0,
    };
    assert_eq!(metrics.get(&100), Some(&expected));
    assert_eq!(metrics.get(&101), Some(&expected));
    assert_eq!(metrics.get(&102), Some(&expected));
    assert_eq!(metrics.get(&103), None);
    assert_eq!(metrics.get(&99), None);
}

/// `/W2` Form A and Form B can be intermixed in a single array. Real
/// CIDFonts use this routinely — explicit triples for outliers and
/// ranges for runs of full-width CJK glyphs.
#[test]
fn test_parse_w2_mixed_forms() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(5),
            Object::Array(vec![Object::Integer(-900), Object::Integer(490), Object::Integer(870)]),
            Object::Integer(200),
            Object::Integer(201),
            Object::Integer(-1000),
            Object::Integer(500),
            Object::Integer(880),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    assert_eq!(
        metrics.get(&5),
        Some(&VerticalMetrics {
            w1y: -900.0,
            v_x: 490.0,
            v_y: 870.0
        })
    );
    let range_default = VerticalMetrics {
        w1y: -1000.0,
        v_x: 500.0,
        v_y: 880.0,
    };
    assert_eq!(metrics.get(&200), Some(&range_default));
    assert_eq!(metrics.get(&201), Some(&range_default));
    assert_eq!(metrics.get(&202), None);
}

/// Missing `/W2` ⇒ `None`. Horizontal-only fonts must skip the HashMap
/// allocation so they pay no per-glyph lookup cost in the hot path.
#[test]
fn test_parse_w2_missing_returns_none() {
    let dict: HashMap<String, Object> = HashMap::new();
    assert!(FontInfo::parse_cid_vertical_metrics(&dict, "Test").is_none());
}

/// Empty `/W2` array ⇒ `None`.
#[test]
fn test_parse_w2_empty_returns_none() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert("W2".to_string(), Object::Array(vec![]));
    assert!(FontInfo::parse_cid_vertical_metrics(&dict, "Test").is_none());
}

/// `/W2` accepts real-valued metrics (some writers use floats for
/// fine-tuned vertical adjustments).
#[test]
fn test_parse_w2_real_values() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(1),
            Object::Real(-987.5),
            Object::Real(501.25),
            Object::Real(879.75),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    assert_eq!(
        metrics.get(&1),
        Some(&VerticalMetrics {
            w1y: -987.5,
            v_x: 501.25,
            v_y: 879.75
        })
    );
}

/// `/W2` Form A with a malformed inner triple must not desynchronise
/// the CID assignment of subsequent triples. The original
/// implementation advanced `j` by 1 on a non-numeric element without
/// touching `emitted`, so every following triple was shifted up by
/// one CID. Spec stance: a triple is atomic — drop the whole triple
/// (advance `j` by 3 and `emitted` by 1) so the CID alignment of the
/// rest of the inner array is preserved.
#[test]
fn test_parse_w2_form_a_skips_malformed_triple_without_desync() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    // CID 10 is intentionally malformed (a name where w1y should be).
    // CID 11 must remain aligned to its proper triple, not slide into
    // CID 10's slot. ~keep
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(10),
            Object::Array(vec![
                Object::Name("Bogus".to_string()),
                Object::Integer(500),
                Object::Integer(880),
                Object::Integer(-1000),
                Object::Integer(500),
                Object::Integer(880),
            ]),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    // CID 10 was malformed: must NOT carry the metrics that belong to CID 11. ~keep
    assert!(
        !metrics.contains_key(&10),
        "malformed CID 10 must not appear in metrics; got {:?}",
        metrics.get(&10)
    );
    // CID 11 must carry its own metrics — not collapsed onto CID 10 or
    // shifted into a different CID slot. ~keep
    assert_eq!(
        metrics.get(&11),
        Some(&VerticalMetrics {
            w1y: -1000.0,
            v_x: 500.0,
            v_y: 880.0
        })
    );
}

/// `/W2` Form B near the top of the u16 range must not silently
/// collapse every overflowing CID onto u16::MAX via saturating
/// arithmetic. The loop must break (with a warning log) when the
/// requested range would wrap past 0xFFFF.
#[test]
fn test_parse_w2_form_b_overflow_does_not_collapse() {
    // c_first = 0xFFFB, c_last = 0xFFFF — fits exactly within u16 so
    // every CID in 65531..=65535 must be inserted distinctly. A
    // saturating-add bug would collapse them all onto u16::MAX (and
    // an unchecked-add bug would wrap around to 0). ~keep
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(0xFFFB),
            Object::Integer(0xFFFF),
            Object::Integer(-1000),
            Object::Integer(500),
            Object::Integer(880),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    let expected = VerticalMetrics {
        w1y: -1000.0,
        v_x: 500.0,
        v_y: 880.0,
    };
    for cid in 0xFFFBu16..=0xFFFFu16 {
        assert_eq!(
            metrics.get(&cid),
            Some(&expected),
            "CID 0x{:04X} must carry the range metrics",
            cid
        );
    }
    assert_eq!(
        metrics.len(),
        5,
        "Form B near u16::MAX should insert 5 distinct entries; got {}",
        metrics.len()
    );
}

/// `/W2` Form A with a CID start near u16::MAX and an inner array
/// long enough to overflow MUST stop emitting on overflow rather than
/// silently collapsing every subsequent CID onto u16::MAX via
/// saturating arithmetic.
#[test]
fn test_parse_w2_form_a_stops_on_overflow() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    // cid_start = 0xFFFE — only two slots remain (0xFFFE, 0xFFFF) so
    // the third triple would wrap. Confirm we emit exactly two
    // distinct CIDs, not three (which would imply two metrics
    // collapsed onto u16::MAX) and not zero (which would imply a
    // panic-on-overflow bug). ~keep
    dict.insert(
        "W2".to_string(),
        Object::Array(vec![
            Object::Integer(0xFFFE),
            Object::Array(vec![
                Object::Integer(-1000),
                Object::Integer(500),
                Object::Integer(880),
                Object::Integer(-900),
                Object::Integer(510),
                Object::Integer(870),
                // CID 0x10000 — overflows; must be DROPPED. ~keep
                Object::Integer(-800),
                Object::Integer(520),
                Object::Integer(860),
            ]),
        ]),
    );
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Test").unwrap();
    assert_eq!(
        metrics.get(&0xFFFE),
        Some(&VerticalMetrics {
            w1y: -1000.0,
            v_x: 500.0,
            v_y: 880.0
        })
    );
    assert_eq!(
        metrics.get(&0xFFFF),
        Some(&VerticalMetrics {
            w1y: -900.0,
            v_x: 510.0,
            v_y: 870.0
        })
    );
    assert_eq!(
        metrics.len(),
        2,
        "Form A overflow must drop overflowing triples; got {} entries",
        metrics.len()
    );
}

/// `/DW2` overrides only `v_y` and `w1y`; `v_x` always defaults to
/// `500` per spec (§9.7.4.3 — only two numbers are settable via /DW2).
#[test]
fn test_parse_dw2_overrides_defaults() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "DW2".to_string(),
        Object::Array(vec![Object::Integer(850), Object::Integer(-1100)]),
    );
    let dw2 = FontInfo::parse_dw2(&dict);
    assert_eq!(dw2.v_y, 850.0);
    assert_eq!(dw2.w1y, -1100.0);
    assert_eq!(dw2.v_x, 500.0, "v_x is not settable via /DW2");
}

/// Missing `/DW2` ⇒ spec defaults `(w1y=-1000, v_x=500, v_y=880)`.
#[test]
fn test_parse_dw2_missing_uses_spec_default() {
    let dict: HashMap<String, Object> = HashMap::new();
    assert_eq!(FontInfo::parse_dw2(&dict), VerticalMetrics::SPEC_DEFAULT);
}

/// Malformed `/DW2` (single element instead of two) ⇒ spec defaults.
/// Better to use safe defaults than expose half-parsed metrics that
/// would shift glyph positions in unpredictable ways.
#[test]
fn test_parse_dw2_short_array_uses_spec_default() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert("DW2".to_string(), Object::Array(vec![Object::Integer(800)]));
    assert_eq!(FontInfo::parse_dw2(&dict), VerticalMetrics::SPEC_DEFAULT);
}

/// `/DW2` with real-valued numbers parses cleanly.
#[test]
fn test_parse_dw2_real_values() {
    let mut dict: HashMap<String, Object> = HashMap::new();
    dict.insert(
        "DW2".to_string(),
        Object::Array(vec![Object::Real(875.5), Object::Real(-990.25)]),
    );
    let dw2 = FontInfo::parse_dw2(&dict);
    assert_eq!(dw2.v_y, 875.5);
    assert_eq!(dw2.w1y, -990.25);
    assert_eq!(dw2.v_x, 500.0);
}

/// `wmode_from_predefined_cmap_name` returns 1 for any name with a `-V`
/// suffix and for the bare legacy `V`. This is the cheap fast path that
/// avoids parsing the encoding CMap stream when we already know the name
/// declares vertical writing.
#[test]
fn test_wmode_from_predefined_cmap_name_vertical() {
    assert_eq!(wmode_from_predefined_cmap_name("Identity-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("UniJIS-UTF16-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("UniGB-UTF16-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("UniCNS-UTF16-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("UniKS-UTF16-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("GBK-EUC-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("90ms-RKSJ-V"), 1);
    assert_eq!(wmode_from_predefined_cmap_name("V"), 1);
}

/// Horizontal-mode names (the overwhelming majority) must return 0 so
/// the wmode flag stays cold for normal documents.
#[test]
fn test_wmode_from_predefined_cmap_name_horizontal() {
    assert_eq!(wmode_from_predefined_cmap_name("Identity-H"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("UniJIS-UTF16-H"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("UniGB-UTF16-H"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("H"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("WinAnsiEncoding"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("MacRomanEncoding"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("Adobe-Japan1-6"), 0);
    // Edge case: the substring `-V` appears inside but not as a suffix. ~keep
    assert_eq!(wmode_from_predefined_cmap_name("V-foo"), 0);
    assert_eq!(wmode_from_predefined_cmap_name("Volt"), 0);
}

/// GH#1827: an embedded CID CMap stream can declare its own writing mode
/// with a `/WMode 1 def` directive even when its `/CMapName` is a
/// horizontal predefined name. `resolve_encoding_writing_mode` must read
/// the directive from the stream rather than trust the name alone. ~keep
#[test]
fn resolve_encoding_writing_mode_reads_wmode_from_embedded_cmap_stream() {
    let doc = minimal_pdf_doc();
    let dict = HashMap::from([("CMapName".to_string(), Object::Name("Identity-H".to_string()))]);
    let enc_obj = Object::Stream {
        dict,
        data: bytes::Bytes::from_static(b"/WMode 1 def"),
    };

    let (name, wmode) = FontInfo::resolve_encoding_writing_mode(&enc_obj, &doc);

    assert_eq!(name.as_deref(), Some("Identity-H"));
    assert_eq!(wmode, 1);
}

/// Control for the test above: the same `/CMapName` given as a plain
/// dictionary, not a stream, never attempts to decode a CMap and falls
/// back to the name-based signal alone (0 for a horizontal name).
#[test]
fn resolve_encoding_writing_mode_dictionary_encoding_gives_zero() {
    let doc = minimal_pdf_doc();
    let dict = HashMap::from([("CMapName".to_string(), Object::Name("Identity-H".to_string()))]);
    let enc_obj = Object::Dictionary(dict);

    let (name, wmode) = FontInfo::resolve_encoding_writing_mode(&enc_obj, &doc);

    assert_eq!(name.as_deref(), Some("Identity-H"));
    assert_eq!(wmode, 0);
}

/// `FontInfo::get_vertical_metrics` returns per-CID metrics when
/// available, falls back to `/DW2` defaults otherwise. This is the
/// accessor the rasterizer and extractor call on the hot path of every
/// vertical-mode glyph.
#[test]
fn test_get_vertical_metrics_lookup_precedence() {
    let mut per_cid: HashMap<u16, VerticalMetrics> = HashMap::new();
    per_cid.insert(
        7,
        VerticalMetrics {
            w1y: -900.0,
            v_x: 480.0,
            v_y: 870.0,
        },
    );

    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.cid_vertical_metrics = Some(per_cid);
        f.cid_default_vertical_metrics = VerticalMetrics {
            w1y: -1050.0,
            v_x: 500.0,
            v_y: 900.0,
        };
    });

    assert_eq!(
        font.get_vertical_metrics(7),
        VerticalMetrics {
            w1y: -900.0,
            v_x: 480.0,
            v_y: 870.0
        }
    );
    assert_eq!(
        font.get_vertical_metrics(99),
        VerticalMetrics {
            w1y: -1050.0,
            v_x: 500.0,
            v_y: 900.0
        }
    );
}

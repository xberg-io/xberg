use super::*;

#[test]
fn test_standard_font_width_not_applied_with_widths_array() {
    let font = FontInfo {
        base_font: "Times-Roman".to_string(),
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
        cid_to_gid_map: None,
        cid_system_info: None,
        cid_font_type: None,
        widths: Some(vec![999.0]),
        first_char: Some(65),
        last_char: Some(65),
        font_matrix_a: 0.001,
        default_width: 500.0,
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

    assert_eq!(font.get_glyph_width(65), 999.0);
}

#[test]
fn test_standard_font_width_not_applied_to_unknown_font() {
    let font = FontInfo {
        base_font: "MyCustomFont".to_string(),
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
        cid_to_gid_map: None,
        cid_system_info: None,
        cid_font_type: None,
        widths: None,
        first_char: None,
        last_char: None,
        font_matrix_a: 0.001,
        default_width: 500.0,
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

    assert_eq!(font.get_glyph_width(65), 500.0);
}

/// Pins the standard-14 fallback path in `get_byte_to_width_table`:
/// when `widths` is `None`, the table must be populated from
/// `get_standard_font_width` (PDF spec Appendix D metrics), not
/// from `default_width`. Also pins the fallback-within-the-fallback
/// for byte codes that don't appear in the standard-14 table —
/// those still use `default_width`.
#[test]
fn fallback_uses_standard_14_metrics_when_widths_absent() {
    let font = FontInfo {
        base_font: "Helvetica".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: Some(400),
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

    let table = font.get_byte_to_width_table();

    assert_eq!(table[32], 278.0, "space");
    assert_eq!(table[48], 556.0, "digit '0'");
    assert_eq!(table[65], 667.0, "'A'");
    assert_eq!(table[87], 944.0, "'W'");

    assert_eq!(table[0], 1000.0, "NUL -> default_width fallback");
}

#[test]
fn winansi_apostrophe_and_grave_use_their_own_standard_14_widths() {
    let width = |base: &str, enc: &str, code: u16| {
        make_font(|f| {
            f.base_font = base.to_string();
            f.encoding = Encoding::Standard(enc.to_string());
        })
        .get_glyph_width(code)
    };
    assert_eq!(width("Helvetica", "WinAnsiEncoding", 39), 191.0);
    assert_eq!(width("Helvetica", "WinAnsiEncoding", 96), 333.0);
    assert_eq!(width("Helvetica-Bold", "WinAnsiEncoding", 39), 238.0);
    assert_eq!(width("Helvetica-Bold", "WinAnsiEncoding", 96), 333.0);
    assert_eq!(width("Times-Roman", "WinAnsiEncoding", 39), 180.0);
    assert_eq!(width("Helvetica", "StandardEncoding", 39), 222.0);
    assert_eq!(width("Helvetica", "StandardEncoding", 96), 222.0);
}

/// A spacing accent takes its standard-14 width wherever the font's encoding places it:
/// WinAnsi, StandardEncoding, MacRoman or an encoding dictionary. ASCII `^` and `~` and the
/// StandardEncoding `quoteleft` at 96 keep their own widths.
#[test]
fn spacing_accents_use_their_standard_14_widths_in_every_encoding() {
    let width = |base: &str, encoding: Encoding, code: u16| {
        make_font(|f| {
            f.base_font = base.to_string();
            f.encoding = encoding;
        })
        .get_glyph_width(code)
    };
    let standard = |name: &str| Encoding::Standard(name.to_string());
    for base in ["Helvetica", "Helvetica-BoldOblique", "Times-Roman", "Times-BoldItalic"] {
        for code in [136, 152, 168, 175, 180, 184] {
            assert_eq!(
                width(base, standard("WinAnsiEncoding"), code),
                333.0,
                "{base} WinAnsi {code}"
            );
        }
        for code in 193..=207 {
            if code != 201 && code != 204 {
                assert_eq!(
                    width(base, standard("StandardEncoding"), code),
                    333.0,
                    "{base} Standard {code}"
                );
            }
        }
        for code in [96, 171, 172, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255] {
            assert_eq!(
                width(base, standard("MacRomanEncoding"), code),
                333.0,
                "{base} MacRoman {code}"
            );
        }
        let custom = Encoding::Custom(HashMap::from([(65, '\u{b4}'), (66, '\u{2c7}'), (96, '`')]));
        assert_eq!(width(base, custom.clone(), 65), 333.0, "{base} custom acute");
        assert_eq!(width(base, custom.clone(), 66), 333.0, "{base} custom caron");
        assert_eq!(width(base, custom, 96), 333.0, "{base} custom grave");
    }
    assert_eq!(width("Helvetica", standard("WinAnsiEncoding"), 94), 469.0);
    assert_eq!(width("Helvetica", standard("WinAnsiEncoding"), 126), 584.0);
    assert_eq!(width("Helvetica", standard("StandardEncoding"), 96), 222.0);
}

/// A four-byte code in a mixed-width embedded codespace keeps all 32 bits,
/// so it reaches the CID lookup instead of collapsing to code 0.
#[test]
fn text_char_iter_keeps_four_byte_codespace_codes_whole() {
    let cmap = crate::fonts::cid_cmap::parse_cid_cmap(
        b"2 begincodespacerange\n<41> <5A>\n<80000000> <8FFFFFFF>\nendcodespacerange\n\
              1 begincidrange\n<80010000> <8001FFFF> 1\nendcidrange\n",
    )
    .unwrap();
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.embedded_cid_map = Some(std::sync::Arc::new(cmap));
    });
    let codes: Vec<(u32, usize)> =
        crate::fonts::unicode_decode::TextCharIter::new(&[0x41, 0x80, 0x01, 0x00, 0x01], Some(&font)).collect();
    assert_eq!(codes, vec![(0x41, 1), (0x8001_0001, 4)]);
    assert_eq!(font.code_to_cid(0x8001_0001), 2);
}

#[test]
fn winansi_double_quotes_use_the_times_family_standard_14_widths() {
    let width = |base: &str, enc: &str, code: u16| {
        make_font(|f| {
            f.base_font = base.to_string();
            f.encoding = Encoding::Standard(enc.to_string());
        })
        .get_glyph_width(code)
    };
    for code in [147, 148] {
        assert_eq!(width("Times-Roman", "WinAnsiEncoding", code), 444.0);
        assert_eq!(width("Times-Bold", "WinAnsiEncoding", code), 500.0);
        assert_eq!(width("Times-BoldItalic", "WinAnsiEncoding", code), 500.0);
        assert_eq!(width("Times-Italic", "WinAnsiEncoding", code), 556.0);
    }
    for code in [170, 186] {
        assert_eq!(width("Times-Bold", "StandardEncoding", code), 500.0);
    }
}

/// Fix A — ToUnicode present but code not covered → U+FFFD (no Priority-3 fallback).
///
/// A Type0 font with Adobe-GB1 ordering, a *non-Identity* predefined-CMap
/// encoding (`UniGB-UCS2-H` → `Encoding::Standard`), and a ToUnicode CMap
/// covering only A–Z. The Fix-A guard is deliberately scoped to
/// non-Identity Type0 fonts (Identity fonts map CID→Unicode directly
/// have a valid CMap-miss fallback), so the encoding here must be a real
/// predefined CMap — not Identity-H — for this guard to apply in
/// production. Querying code 0x0061 (not in the ToUnicode CMap) must
/// return U+FFFD, NOT the CJK character the Priority-3 predefined CMap
/// lookup would otherwise produce.
#[test]
fn test_fix_a_tounicode_present_miss_returns_fffd_not_cjk() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "GB1".to_string(),
        supplement: 2,
    });
    let font = make_type0_font(Some(make_tounicode_az()), "UniGB-UCS2-H", cid_system_info);

    let result = font.char_to_unicode(0x0061);
    assert_eq!(
        result,
        Some("\u{FFFD}".to_string()),
        "Type0 font with ToUnicode present but missing code 0x61 must return U+FFFD, \
             not fall through to predefined CMap"
    );

    assert_eq!(font.char_to_unicode(0x0041), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x005A), Some("Z".to_string()));
}

/// Fix A — ToUnicode absent, Priority-3 predefined CMap is triggered.
///
/// A Type0 font with Adobe-Japan1 ordering and NO ToUnicode CMap.
/// Querying CID 843 must return U+3042 (あ) via the predefined CMap.
///
/// `Identity-H` resolves to `Encoding::Identity` (as in production);
/// combined with a non-Identity CIDSystemInfo ordering (Japan1) and no
/// ToUnicode CMap, the lookup routes through the predefined-CMap path
/// (`lookup_predefined_cmap`) rather than treating the CID as a raw
/// Unicode code point.
#[test]
fn test_fix_a_no_tounicode_priority3_triggered() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Japan1".to_string(),
        supplement: 4,
    });
    let font = make_type0_font(None, "Identity-H", cid_system_info);

    let result = font.char_to_unicode(843);
    assert_eq!(
        result,
        Some("\u{3042}".to_string()),
        "Type0 font without ToUnicode must use predefined CMap for CID 843 → U+3042"
    );
}

/// Fix C — OOB CID guard: CID well beyond the Adobe-GB1 maximum → None.
///
/// lookup_predefined_cmap with an OOB CID must return None without panicking.
#[test]
fn test_fix_c_oob_cid_returns_none() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "GB1".to_string(),
        supplement: 2,
    });
    // CID 99_999 is far beyond CID_MAX_GB1 (30_283).
    // The function takes u16, so we use the max u16 value (65535) which still
    // exceeds CID_MAX_GB1. ~keep
    let result = lookup_predefined_cmap("UniGB-UCS2-H", &cid_system_info, 65535);
    assert_eq!(result, None, "OOB CID (65535 > CID_MAX_GB1 30283) must return None");

    let cid_japan = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Japan1".to_string(),
        supplement: 4,
    });
    let result_j = lookup_predefined_cmap("UniJIS-UCS2-H", &cid_japan, 65535);
    assert_eq!(
        result_j, None,
        "OOB CID (65535 > CID_MAX_JAPAN1 23059) must return None"
    );
}

/// Fix B — C0 control character filter: ToUnicode mapping to U+0007 (BEL) → U+FFFD.
///
/// A ToUnicode CMap that explicitly maps code 0x0001 to U+0007 (BEL).
/// The function must return U+FFFD, not the BEL character.
#[test]
fn test_fix_b_control_char_filter_returns_fffd() {
    let font = make_type0_font(Some(make_tounicode_bel()), "Identity-H", None);

    let result = font.char_to_unicode(0x0001);
    assert_eq!(
        result,
        Some("\u{FFFD}".to_string()),
        "Code mapping to U+0007 (BEL) must be filtered to U+FFFD by Fix B"
    );
}

#[test]
fn should_decode_a_c0_label_for_an_embedded_blank_glyph_as_space() {
    use crate::fonts::bundled::DEJAVU_SANS;

    let face = FontRef::new(DEJAVU_SANS).expect("bundled DejaVu Sans is a TrueType font");
    let charmap = face.charmap();
    let blank = charmap.map('\u{2002}').expect("en-space glyph");
    let visible = charmap.map('A').expect("visible glyph");
    let metrics = face.glyph_metrics(Size::unscaled(), LocationRef::default());
    let blank_bounds = metrics.bounds(blank).expect("valid en-space glyph");
    assert_eq!(blank_bounds.x_min, blank_bounds.x_max);
    assert_eq!(blank_bounds.y_min, blank_bounds.y_max);
    assert!(metrics.advance_width(blank).is_some_and(|width| width > 0.0));
    let visible_bounds = metrics.bounds(visible).expect("valid visible glyph");
    assert!(visible_bounds.x_max > visible_bounds.x_min && visible_bounds.y_max > visible_bounds.y_min);

    // CID 1 and CID 2 use the same en-space GID, with different ToUnicode labels.
    // CID 3 uses a visible GID with the same C0 label as CID 1. ~keep
    let blank = u16::try_from(blank.to_u32()).expect("en-space GID fits CIDToGIDMap");
    let visible = u16::try_from(visible.to_u32()).expect("visible GID fits CIDToGIDMap");
    assert!(blank > 3, "the en-space GID lies outside the explicit CID map");
    let cmap = format!(
        "1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n4 beginbfchar\n\
        <0001> <0007>\n<0002> <0020>\n<0003> <0007>\n<{blank:04X}> <0007>\nendbfchar"
    );
    let csi = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Identity".to_string(),
        supplement: 0,
    };
    let mut font = make_type0_font(Some(cmap.into_bytes()), "Identity-H", Some(csi));
    font.base_font = "DejaVuSans".to_string();
    font.cid_font_type = Some("CIDFontType2".to_string());
    font.embedded_font_data = Some(Arc::new(DEJAVU_SANS.to_vec()));
    font.is_truetype_font = true;
    font.cid_to_gid_map = Some(CIDToGIDMap::Explicit(vec![0, blank, blank, visible]));

    assert_eq!(font.char_to_unicode(2).as_deref(), Some(" "));
    assert_eq!(font.char_to_unicode(3).as_deref(), Some("\u{FFFD}"));
    assert_eq!(font.char_to_unicode(u32::from(blank)).as_deref(), Some("\u{FFFD}"));
    let decoded_blank = font.char_to_unicode(1);
    assert!(
        matches!(decoded_blank.as_deref(), Some(" " | "\u{2002}")),
        "the en-space glyph supplies a word boundary, got {decoded_blank:?}",
    );

    // A cached map from another font cannot prove an embedded space here. Its GID is different
    // from the glyph this program maps to U+0020. ~keep
    assert_ne!(charmap.map(' '), Some(GlyphId::from(blank)));
    let mut synthetic = truetype_program_with_cmap(0x20, blank);
    let unrelated = TrueTypeCMap::from_font_data(&synthetic).expect("Unicode cmap from another font");
    font.set_truetype_cmap(Some(unrelated));
    assert_eq!(font.char_to_unicode(1).as_deref(), Some("\u{FFFD}"));

    // Relabel the synthetic cmap's first encoding record as Macintosh Roman. ~keep
    synthetic[32..36].copy_from_slice(&[0, 1, 0, 0]);
    let legacy = TrueTypeCMap::from_font_data(&synthetic).expect("legacy-only cmap");
    assert!(!legacy.is_unicode());
    assert_eq!(legacy.get_unicode(blank), Some(' '));
    font.set_truetype_cmap(Some(legacy));
    assert_eq!(font.char_to_unicode(1).as_deref(), Some("\u{FFFD}"));
}

/// With a present-but-incomplete `/ToUnicode` on an Identity-H Type0 font, a
/// drawn CID absent from it has no Unicode anywhere in the file, so it must
/// decode to U+FFFD rather than a numeric *guess* — the CID read as a code
/// point, or the GID via the standard glyph-name table → AGL. Both guess
/// paths are exercised: 0x0100 (CID-as-char) and 0x003A (gid 0x3A = "colon");
/// `cid_to_gid_map` is set so the gid→glyph-name path is actually reachable.
#[test]
fn test_type0_tounicode_gap_returns_fffd_not_guess() {
    let mut font = make_type0_font(Some(make_tounicode_single_z()), "Identity-H", None);
    font.cid_to_gid_map = Some(CIDToGIDMap::Identity);

    assert_eq!(font.char_to_unicode(0x0041), Some("Z".to_string()));
    assert_eq!(
        font.char_to_unicode(0x0100),
        Some("\u{FFFD}".to_string()),
        "uncovered CID must not be guessed as CID-as-Unicode"
    );
    assert_eq!(
        font.char_to_unicode(0x003A),
        Some("\u{FFFD}".to_string()),
        "uncovered CID must not be guessed via gid→glyph-name→AGL"
    );
}

/// Without a `/ToUnicode`, the CID-as-Unicode heuristic still applies — many
/// generators assign CID == Unicode — so this path must not regress to U+FFFD.
#[test]
fn test_type0_no_tounicode_keeps_cid_as_unicode() {
    let mut font = make_type0_font(None, "Identity-H", None);
    font.cid_to_gid_map = Some(CIDToGIDMap::Identity);
    assert_eq!(font.char_to_unicode(0x0100), Some("\u{0100}".to_string()));
}

/// An Identity-ordered embedded CIDFontType2 says its codes are glyph IDs, not
/// Unicode: without a usable cmap/post mapping or `/ToUnicode`, it must not print
/// the glyph IDs as arbitrary punctuation/letters. Space stays for word boundaries.
#[test]
fn test_type0_identity_embedded_cidfonttype2_without_cmap_is_fffd() {
    let csi = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Identity".to_string(),
        supplement: 0,
    };
    let mut font = make_type0_font(None, "Identity-H", Some(csi));
    font.cid_font_type = Some("CIDFontType2".to_string());
    font.embedded_font_data = Some(std::sync::Arc::new(vec![0; 64]));
    font.cid_to_gid_map = Some(CIDToGIDMap::Identity);

    for code in [0x0021, 0x0024, 0x0041, 0x00E9] {
        assert_eq!(
            font.char_to_unicode(code),
            Some("\u{FFFD}".to_string()),
            "glyph ID 0x{code:04X} must not become a character"
        );
    }
    assert_eq!(font.char_to_unicode(0x0020), Some(" ".to_string()));
}

/// Without an embedded program the Identity CID-as-Unicode fallback still applies.
#[test]
fn test_type0_identity_without_embedded_font_keeps_cid_as_unicode() {
    let csi = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Identity".to_string(),
        supplement: 0,
    };
    let mut font = make_type0_font(None, "Identity-H", Some(csi));
    font.cid_font_type = Some("CIDFontType2".to_string());
    font.cid_to_gid_map = Some(CIDToGIDMap::Identity);
    assert_eq!(font.char_to_unicode(0x0041), Some("A".to_string()));
}

/// With an explicit `/CIDToGIDMap` stream, character codes are CIDs that the stream
/// maps to glyph IDs, not glyph IDs themselves: without a usable cmap or `/ToUnicode`
/// they keep the CID-as-Unicode fallback, as the page's codes are Unicode values.
#[test]
fn test_type0_identity_embedded_cidfonttype2_with_explicit_cid_to_gid_map_keeps_cid_as_unicode() {
    let csi = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Identity".to_string(),
        supplement: 0,
    };
    let mut font = make_type0_font(None, "Identity-H", Some(csi));
    font.cid_font_type = Some("CIDFontType2".to_string());
    font.embedded_font_data = Some(std::sync::Arc::new(vec![0; 64]));
    font.cid_to_gid_map = Some(CIDToGIDMap::Explicit(vec![0; 0x80]));

    for code in [0x0021, 0x0041, 0x00E9] {
        assert_eq!(
            font.char_to_unicode(code),
            Some(char::from_u32(code).unwrap().to_string()),
            "CID 0x{code:04X} must decode as its code point"
        );
    }
}

/// For an Identity-ordered font with a present-but-incomplete `/ToUnicode`, an
/// uncovered CID decodes to U+FFFD (honest gap) rather than the CID-as-Unicode guess —
/// except whitespace (0x20 → space), which is retained so word boundaries survive.
#[test]
fn test_type0_identity_uncovered_cid_is_fffd_keeps_space() {
    let csi = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Identity".to_string(),
        supplement: 0,
    };
    let mut font = make_type0_font(Some(make_tounicode_single_z()), "Identity-H", Some(csi));
    font.cid_to_gid_map = Some(CIDToGIDMap::Identity);

    assert_eq!(font.char_to_unicode(0x0041), Some("Z".to_string()), "ToUnicode hit");
    assert_eq!(font.char_to_unicode(0x0020), Some(" ".to_string()), "space retained");
    assert_eq!(
        font.char_to_unicode(0x0043),
        Some("\u{FFFD}".to_string()),
        "uncovered non-space Identity CID must be U+FFFD"
    );
}

/// A present-but-*empty* `/ToUnicode` (0 bfchar/bfrange) maps nothing, so it must count
/// as absent and an Identity-ordered font must recover its text via CID-as-Unicode. The
/// `CIDToGIDMap` here remaps each letter to a low *punctuation* GID, so the GID→standard-
/// glyph-name→AGL guess (if it ran) would yield `J)'(i#`; CID-as-Unicode must win instead.
/// This is the faithful subset case the `CIDToGIDMap::Identity` variant can't reproduce.
#[test]
fn test_type0_identity_empty_tounicode_keeps_cid_as_unicode() {
    let csi = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Identity".to_string(),
        supplement: 1,
    };
    let mut font = make_type0_font(Some(make_tounicode_empty()), "Identity-H", Some(csi));

    let letters = [
        (0x004A, "J"),
        (0x0075, "u"),
        (0x0073, "s"),
        (0x0074, "t"),
        (0x0069, "i"),
        (0x006E, "n"),
    ];
    let mut gid_map = vec![0u16; 0x80];
    for (i, (cid, _)) in letters.iter().enumerate() {
        gid_map[*cid as usize] = 0x21 + i as u16;
    }
    font.cid_to_gid_map = Some(CIDToGIDMap::Explicit(gid_map));

    for (cid, ch) in letters {
        assert_eq!(
            font.char_to_unicode(cid),
            Some(ch.to_string()),
            "empty /ToUnicode + Identity ordering must use CID-as-Unicode for 0x{cid:04X}, \
                 not the GID→glyph-name guess"
        );
    }
}

/// `make_type0_font` must mirror the real `parse_encoding`
/// mapping. A direct guard so a future revert of the helper is caught
/// tightly (the Fix-A/B tests above only assert it *indirectly* via
/// `char_to_unicode` outcomes).
#[test]
fn test_make_type0_font_encoding_matches_parser() {
    assert!(
        matches!(make_type0_font(None, "Identity-H", None).encoding, Encoding::Identity),
        "Identity-H must map to Encoding::Identity (production never yields Standard(\"Identity-H\"))"
    );
    assert!(
        matches!(make_type0_font(None, "Identity-V", None).encoding, Encoding::Identity),
        "Identity-V must map to Encoding::Identity"
    );
    match make_type0_font(None, "WinAnsiEncoding", None).encoding {
        Encoding::Standard(ref n) => assert_eq!(n, "WinAnsiEncoding"),
        other => panic!("non-Identity name must stay Encoding::Standard, got {other:?}"),
    }
    match make_type0_font(None, "UniGB-UCS2-H", None).encoding {
        Encoding::Standard(ref n) => assert_eq!(n, "UniGB-UCS2-H"),
        other => panic!("predefined CMap name must be Encoding::Standard, got {other:?}"),
    }
}

/// Type0/CID fonts read ascent/descent from the CIDFont descendant's FontDescriptor
/// (§9.7.4 / Table 117), not from the Type0 wrapper (which has no top-level
/// /FontDescriptor). Verify that `FontInfo::from_dict` on a Type0 font with a
/// descendant FontDescriptor that carries Ascent=800 / Descent=-200 yields
/// ascent ≈ 0.8 and descent ≈ -0.2 (both normalised from 1/1000-em to fraction-of-em).
#[test]
fn test_type0_ascent_descent_from_descendant_descriptor() {
    let mut desc: HashMap<String, Object> = HashMap::new();
    desc.insert("Type".to_string(), Object::Name("FontDescriptor".to_string()));
    desc.insert("Ascent".to_string(), Object::Integer(800));
    desc.insert("Descent".to_string(), Object::Integer(-200));

    let mut cidfont: HashMap<String, Object> = HashMap::new();
    cidfont.insert("Type".to_string(), Object::Name("Font".to_string()));
    cidfont.insert("Subtype".to_string(), Object::Name("CIDFontType0".to_string()));
    cidfont.insert("BaseFont".to_string(), Object::Name("TestCIDFont".to_string()));
    cidfont.insert("DW".to_string(), Object::Integer(1000));
    cidfont.insert(
        "CIDSystemInfo".to_string(),
        Object::Dictionary({
            let mut si = HashMap::new();
            si.insert("Registry".to_string(), Object::String(b"Adobe".to_vec()));
            si.insert("Ordering".to_string(), Object::String(b"Identity".to_vec()));
            si.insert("Supplement".to_string(), Object::Integer(0));
            si
        }),
    );
    cidfont.insert("FontDescriptor".to_string(), Object::Dictionary(desc));

    let mut type0: HashMap<String, Object> = HashMap::new();
    type0.insert("Type".to_string(), Object::Name("Font".to_string()));
    type0.insert("Subtype".to_string(), Object::Name("Type0".to_string()));
    type0.insert("BaseFont".to_string(), Object::Name("TestType0Font".to_string()));
    type0.insert("Encoding".to_string(), Object::Name("Identity-H".to_string()));
    type0.insert(
        "DescendantFonts".to_string(),
        Object::Array(vec![Object::Dictionary(cidfont)]),
    );

    let doc = minimal_pdf_doc();
    let font =
        FontInfo::from_dict(&Object::Dictionary(type0), &doc).expect("Type0 font with inline descendant must parse");

    assert!(
        (font.ascent - 0.8).abs() < 1e-4,
        "Expected ascent ≈ 0.8 (800/1000), got {}",
        font.ascent
    );
    assert!(
        (font.descent - (-0.2)).abs() < 1e-4,
        "Expected descent ≈ -0.2 (-200/1000), got {}",
        font.descent
    );
}

/// An underscore-joined /Differences name gives the letters of all its components, not the first
/// (Adobe Glyph List specification): `f_f_i` is `ffi` (#2689).
#[test]
fn test_differences_underscore_name_decodes_every_component() {
    let doc = minimal_pdf_doc();
    for (name, letters) in [
        ("f_f_i", "ffi"),
        ("f_f", "ff"),
        ("f_i", "fi"),
        ("f_l", "fl"),
        ("f_f_l", "ffl"),
        ("s_t", "st"),
    ] {
        let (_enc, multi, _names) =
            FontInfo::parse_encoding(&encoding_naming_code_65(name), &doc, None, false).unwrap();
        assert_eq!(multi.get(&65).map(String::as_str), Some(letters), "{name}");
    }
}

/// The Adobe Glyph List algorithm: drop everything from the first `.`, split on `_`, map each
/// component and let the empty and unknown ones contribute nothing.
#[test]
fn test_glyph_name_to_unicode_string_follows_the_agl_algorithm() {
    for (name, expected) in [
        ("uni0066_uni0069", Some("fi")),
        ("f_i.alt", Some("fi")),
        ("f.alt_i", Some("f")),
        ("f__i", Some("fi")),
        ("_f", Some("f")),
        ("zzz_i", Some("i")),
        ("a_b", Some("ab")),
        ("uni00660069", Some("fi")),
        ("uni00660069_x", Some("fix")),
        ("uni0066_uniD800_i", Some("fi")),
        ("zzz_yyy", None),
        ("_", None),
    ] {
        assert_eq!(glyph_name_to_unicode_string(name).as_deref(), expected, "{name}");
    }
}

#[test]
fn test_differences_underscore_names_follow_the_agl_algorithm() {
    let doc = minimal_pdf_doc();
    for (name, letters) in [
        ("uni0066_uni0069", "fi"),
        ("f_i.alt", "fi"),
        ("f.alt_i", "f"),
        ("f__i", "fi"),
        ("zzz_i", "i"),
        ("a_b", "ab"),
    ] {
        let (_enc, multi, _names) =
            FontInfo::parse_encoding(&encoding_naming_code_65(name), &doc, None, false).unwrap();
        assert_eq!(multi.get(&65).map(String::as_str), Some(letters), "{name}");
    }
}

/// Control: a name in which no component maps leaves the base encoding's letter for the code, as before.
#[test]
fn test_differences_underscore_name_with_no_known_component_keeps_the_base_letter() {
    let doc = minimal_pdf_doc();
    let (enc, multi, _names) =
        FontInfo::parse_encoding(&encoding_naming_code_65("zzz_yyy"), &doc, None, false).unwrap();
    assert!(multi.is_empty(), "{multi:?}");
    assert!(
        matches!(&enc, Encoding::Custom(map) if map.get(&65) == Some(&'A')),
        "{enc:?}"
    );
}

/// Task 1 verify: the /Differences glyph name survives parse time.
#[test]
fn test_diff_glyph_names_retains_period_for_code_58() {
    let doc = minimal_pdf_doc();
    let (_enc, _multi, diff_names) = FontInfo::parse_encoding(&cmmi_like_encoding_obj(), &doc, None, false).unwrap();
    assert_eq!(diff_names.get(&58).map(String::as_str), Some("period"));
    assert_eq!(diff_names.get(&44).map(String::as_str), Some("arrowhookleft"));
}

/// Task 2 verify: the closed-set AGL punctuation helper.
#[test]
fn test_punctuation_unicode_for_glyph_name_closed_set() {
    assert_eq!(punctuation_unicode_for_glyph_name("period"), Some("."));
    assert_eq!(punctuation_unicode_for_glyph_name("comma"), Some(","));
    assert_eq!(punctuation_unicode_for_glyph_name("hyphen"), Some("-"));
    assert_eq!(punctuation_unicode_for_glyph_name("minus"), Some("\u{2212}"));
    assert_eq!(punctuation_unicode_for_glyph_name("colon"), None);
    assert_eq!(punctuation_unicode_for_glyph_name("logicalnot"), None);
    assert_eq!(punctuation_unicode_for_glyph_name("A"), None);
}

/// Task 2 verify: the non-sensible-symbol predicate.
#[test]
fn test_is_non_sensible_symbol() {
    assert!(is_non_sensible_symbol("\u{00AC}"));
    assert!(is_non_sensible_symbol("\u{2192}"));
    assert!(is_non_sensible_symbol("\u{2212}"));
    assert!(!is_non_sensible_symbol("."));
    assert!(!is_non_sensible_symbol(","));
    assert!(!is_non_sensible_symbol("-"));
    assert!(!is_non_sensible_symbol("5"));
    assert!(!is_non_sensible_symbol("A"));
    assert!(!is_non_sensible_symbol(""));
    assert!(!is_non_sensible_symbol("ff"));
}

/// Task 3 verify (Interception A): a non-sensible ToUnicode hit (U+00AC) for
/// a `/period`-named code is recovered to `.`.
#[test]
fn test_interception_a_tounicode_non_sensible_symbol_recovered() {
    let cmap = b"beginbfchar\n<003A> <00AC>\nendbfchar";
    let font = cmmi_like_font(Some(cmap), '.');
    assert_eq!(font.char_to_unicode(0x3A), Some(".".to_string()));
}

/// Task 4 verify (Interception B): no ToUnicode, Custom encoding resolves 58
/// to a wrong symbol, but the /Differences /period name overrides to `.`.
#[test]
fn test_interception_b_custom_encoding_punctuation_override() {
    let font = cmmi_like_font(None, '\u{00AC}');
    assert_eq!(font.char_to_unicode(0x3A), Some(".".to_string()));
}

/// Task 5 regression guard: correctly-mapped fonts and genuine symbols are
/// untouched by the punctuation-recovery interceptions.
#[test]
fn test_punctuation_recovery_regression_guard() {
    // (a) A correctly-mapped period via ToUnicode (0x2E → U+002E) with no
    //     special glyph name stays `.` — the hit is already sensible so
    //     Interception A never fires. ~keep
    let cmap_ok = b"beginbfchar\n<002E> <002E>\nendbfchar";
    let font_ok = make_font(|f| {
        f.to_unicode = Some(LazyCMap::new(cmap_ok.to_vec()));
    });
    assert_eq!(font_ok.char_to_unicode(0x2E), Some(".".to_string()));

    // (b) A genuine `logicalnot` glyph (¬) must stay ¬: its /Differences
    //     name is NOT in the punctuation closed set, so neither
    //     interception fires even though the resolved char is a symbol. ~keep
    let cmap_not = b"beginbfchar\n<0021> <00AC>\nendbfchar";
    let mut diff_glyph_names: HashMap<u8, String> = HashMap::new();
    diff_glyph_names.insert(0x21, "logicalnot".to_string());
    let font_not = make_font(|f| {
        f.base_font = "NSCCOE+txexs".to_string();
        f.flags = Some(4);
        f.to_unicode = Some(LazyCMap::new(cmap_not.to_vec()));
        f.diff_glyph_names = diff_glyph_names;
    });
    assert_eq!(font_not.char_to_unicode(0x21), Some("\u{00AC}".to_string()));
}

#[test]
fn indirect_widths_first_char_and_missing_width_are_resolved() {
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "<< /Type /Font /Subtype /TrueType /BaseFont /Foo /FirstChar 6 0 R /LastChar 66 \
             /Widths [4 0 R 5 0 R] /FontDescriptor 7 0 R >>",
        "420",
        "610.5",
        "65",
        "<< /Type /FontDescriptor /FontName /Foo /Flags 32 /MissingWidth 250 >>",
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();

    let font = FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict");

    assert_eq!(font.first_char, Some(65));
    assert_eq!(font.get_glyph_width(65), 420.0);
    assert_eq!(font.get_glyph_width(66), 610.5);
    assert_eq!(font.get_glyph_width(32), 250.0);
}

#[test]
fn indirect_width_entries_do_not_clone_non_numeric_targets() {
    let refs = "4 0 R ".repeat(1_000);
    let array = format!("[{refs}]");
    let pdf = pdf_from_object_bodies(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [] /Count 0 >>",
        "<< /Type /Font /Subtype /TrueType /BaseFont /Foo /FirstChar 65 /LastChar 65 /Widths [4 0 R] >>",
        &array,
    ]);
    let doc = crate::document::PdfDocument::from_bytes(pdf).expect("synthetic PDF must parse");
    let font_obj = doc.load_object(crate::object::ObjectRef::new(3, 0)).unwrap();
    doc.load_object(crate::object::ObjectRef::new(4, 0)).unwrap();
    let clones_before = doc.cached_object_clone_count();

    FontInfo::from_dict(&font_obj, &doc).expect("FontInfo::from_dict");

    assert_eq!(doc.cached_object_clone_count(), clones_before);
}

#[test]
fn cid_width_ranges_cannot_expand_without_bound() {
    let mut w = Vec::new();
    for _ in 0..5_000 {
        w.extend([Object::Integer(0), Object::Integer(65535), Object::Integer(500)]);
    }
    let dict = HashMap::from([("W".to_string(), Object::Array(w))]);

    CID_RANGE_INSERTS.set(0);
    let widths = FontInfo::parse_cid_widths(&dict, "Foo").expect("widths");

    assert_cid_range_expansion_hit_the_budget();
    assert_eq!(widths.get(&7), Some(&500.0));
}

#[test]
fn cid_vertical_metric_ranges_cannot_expand_without_bound() {
    let mut w2 = Vec::new();
    for _ in 0..5_000 {
        w2.extend([
            Object::Integer(0),
            Object::Integer(65535),
            Object::Integer(-1000),
            Object::Integer(500),
            Object::Integer(880),
        ]);
    }
    let dict = HashMap::from([("W2".to_string(), Object::Array(w2))]);

    CID_RANGE_INSERTS.set(0);
    let metrics = FontInfo::parse_cid_vertical_metrics(&dict, "Foo").expect("metrics");

    assert_cid_range_expansion_hit_the_budget();
    assert!(metrics.contains_key(&7));
}

/// Control: an Identity-H predefined name with no font program is flagged
/// for substitution under the collection derived from the name.
#[test]
fn cjk_substitution_flags_identity_h_predefined_name() {
    let info = parse_predefined_cidfont("Ryumin-Light", "Identity-H", "Japan1", "");
    assert_eq!(
        info.cjk_substitution,
        Some(super::super::super::predefined_cidfont::CharacterCollection::AdobeJapan1)
    );
}

/// A descriptor that *declares* a font program (here a /FontFile3 whose
/// target object doesn't exist, so extraction fails) must NOT be
/// substituted: the document intended to embed outlines and the decode
/// failure should surface as a warning, not be masked by a silent
/// sans-serif substitution.
#[test]
fn cjk_substitution_declined_when_font_program_key_present_but_unextractable() {
    let info = parse_predefined_cidfont("Ryumin-Light", "Identity-H", "Japan1", "/FontFile3 99 0 R");
    assert!(info.embedded_font_data.is_none(), "extraction must have failed");
    assert_eq!(
        info.cjk_substitution, None,
        "substitution must not mask a failed embedded-font decode"
    );
}

/// Non-Identity predefined CMaps (90ms-RKSJ-H, GBK-EUC-H, …) carry raw
/// legacy multi-byte codes, not CIDs. Until a charcode→CID CMap pass is
/// wired, such fonts must not be substituted — interpreting a Shift-JIS
/// code as an Adobe-Japan1 CID paints wrong glyphs with no diagnostic.
#[test]
fn cjk_substitution_requires_identity_cmap_encoding() {
    let info = parse_predefined_cidfont("Ryumin-Light-90ms-RKSJ-H", "90ms-RKSJ-H", "Japan1", "");
    assert_eq!(
        info.cjk_substitution, None,
        "non-Identity CMap codes are not CIDs; substitution must decline"
    );
}

/// When the descendant's /CIDSystemInfo names a known collection that
/// disagrees with the one derived from the base-font name, the explicit
/// CIDSystemInfo wins — it is authoritative for CID semantics per
/// ISO 32000-1 §9.7.3.
#[test]
fn cjk_substitution_prefers_cid_system_info_ordering_over_name() {
    let info = parse_predefined_cidfont("Ryumin-Light", "Identity-H", "GB1", "");
    assert_eq!(
        info.cjk_substitution,
        Some(super::super::super::predefined_cidfont::CharacterCollection::AdobeGB1),
        "explicit /CIDSystemInfo Ordering must override the name-derived collection"
    );
}

/// An Identity (or unknown) Ordering carries no collection semantics; the
/// name-derived collection remains the best available signal.
#[test]
fn cjk_substitution_keeps_name_collection_for_identity_ordering() {
    let info = parse_predefined_cidfont("Ryumin-Light", "Identity-H", "Identity", "");
    assert_eq!(
        info.cjk_substitution,
        Some(super::super::super::predefined_cidfont::CharacterCollection::AdobeJapan1)
    );
}

/// With no Type0 Identity font sharing a base name with another font there is nothing to
/// donate, and no font's lazy cmap is parsed to find that out.
#[test]
fn cmap_donation_without_a_recipient_parses_no_cmap() {
    let fonts = [
        truetype_font("ABCDEF+Arial", 0x41),
        truetype_font("Arial", 0x42),
        type0_font_without_program("GHIJKL+Times", Encoding::Identity),
        type0_font_without_program("MNOPQR+Arial", Encoding::Standard("90ms-RKSJ-H".to_string())),
    ];

    let donations = crate::fonts::truetype_cmap::truetype_cmap_donations(fonts.iter());

    assert!(donations.is_empty());
    for font in &fonts {
        assert!(font.truetype_cmap.get().is_none(), "{} was parsed", font.base_font);
    }
}

/// A Type0 Identity font without a cmap is offered the cmap of the font sharing its base
/// name; on equal coverage the smallest donor name wins, and unrelated fonts stay unparsed.
#[test]
fn cmap_donation_offers_a_recipient_the_best_donor_of_its_base_name() {
    let fonts = [
        truetype_font("CCCCCC+Arial", 0x41),
        truetype_font("BBBBBB+Arial", 0x42),
        type0_font_without_program("AAAAAA+Arial", Encoding::Standard("Identity-H".to_string())),
        truetype_font("DDDDDD+Times", 0x43),
    ];

    let donations = crate::fonts::truetype_cmap::truetype_cmap_donations(fonts.iter());

    assert_eq!(donations.keys().collect::<Vec<_>>(), ["Arial"]);
    assert_eq!(donations["Arial"].get_unicode(3), Some('B'));
    assert!(
        fonts[3].truetype_cmap.get().is_none(),
        "a font no recipient shares a name with stays unparsed"
    );
}

/// A Type0 font's UTF-8 CMap name is recognised in any letter case, with or without the
/// hyphen; a simple font never takes the UTF-8 route.
#[test]
fn utf8_cmap_names_match_in_any_case() {
    use crate::fonts::unicode_decode::font_has_utf8_cmap;
    let named = |name: &str| type0_font_without_program("Foo", Encoding::Standard(name.to_string()));

    for name in ["UniJIS-UTF8-H", "Uni-Utf8-H", "uni-utf-8-v", "UTF-8", "utf8"] {
        assert!(font_has_utf8_cmap(&named(name)), "{name}");
    }
    for name in ["UniJIS-UTF16-H", "Identity-H", "utf", "UTF_8", "utf-", "8ftu", ""] {
        assert!(!font_has_utf8_cmap(&named(name)), "{name}");
    }
    let mut simple = named("UniJIS-UTF8-H");
    simple.subtype = "TrueType".to_string();
    assert!(!font_has_utf8_cmap(&simple));
}

/// Only the first sighting of an unsupported predefined CMap name reports, however many
/// glyphs and fonts ask afterwards.
#[test]
fn unsupported_predefined_cmap_is_reported_once_per_name() {
    let name = "Test-ReportedOncePerName-H";
    let other = "Test-ReportedOncePerName-V";

    assert!(first_unsupported_predefined_cmap_warning(name));
    assert!(!first_unsupported_predefined_cmap_warning(name));
    assert!(!first_unsupported_predefined_cmap_warning(name));
    assert!(first_unsupported_predefined_cmap_warning(other));
    assert!(!first_unsupported_predefined_cmap_warning(other));
}

/// The once-per-name report holds across threads: a name one thread reported stays
/// reported for every other thread, and a name first seen on another thread reports there.
#[test]
fn unsupported_predefined_cmap_is_reported_once_per_name_across_threads() {
    let name = "Test-ReportedOnceAcrossThreads-H";
    let other = "Test-ReportedOnceAcrossThreads-V";

    assert!(first_unsupported_predefined_cmap_warning(name));
    let (repeat_elsewhere, first_elsewhere, repeat_of_first) = std::thread::spawn(move || {
        (
            first_unsupported_predefined_cmap_warning(name),
            first_unsupported_predefined_cmap_warning(other),
            first_unsupported_predefined_cmap_warning(other),
        )
    })
    .join()
    .expect("warning thread");
    assert!(!repeat_elsewhere);
    assert!(first_elsewhere);
    assert!(!repeat_of_first);
    assert!(!first_unsupported_predefined_cmap_warning(other));
    assert!(!first_unsupported_predefined_cmap_warning(name));
}

/// Loading a Type0 font adopts its CIDFontType2 descendant's /FontFile2 without parsing the
/// cmap; the first `truetype_cmap()` call parses it from the adopted bytes.
#[test]
fn descendant_truetype_cmap_is_parsed_on_first_use() {
    let font = parse_type0_with_descendant_font_file2("CIDFontType2");

    assert_eq!(
        font.embedded_font_data.as_deref(),
        Some(&truetype_program_with_cmap(0x41, 3))
    );
    assert!(font.is_truetype_font);
    assert!(
        font.truetype_cmap.get().is_none(),
        "loading the font must not parse the cmap"
    );
    assert_eq!(font.truetype_cmap().and_then(|cmap| cmap.get_unicode(3)), Some('A'));
}

/// A CIDFontType0 descendant's glyphs are not addressed through a TrueType cmap, so its
/// /FontFile2 is adopted as the program but never donates a cmap.
#[test]
fn cid_font_type0_descendant_font_file2_yields_no_truetype_cmap() {
    let font = parse_type0_with_descendant_font_file2("CIDFontType0");

    assert!(font.embedded_font_data.is_some());
    assert!(!font.is_truetype_font);
    assert!(font.truetype_cmap().is_none());
}

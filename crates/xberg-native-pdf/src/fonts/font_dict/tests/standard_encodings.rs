use super::*;

/// When neither `/W2` nor `/DW2` is parsed, `get_vertical_metrics`
/// returns the spec defaults — keeping rendering correct for the common
/// case of a CIDFont that ships only horizontal metrics but is used in
/// a vertical context (caller has already established wmode=1 by name).
#[test]
fn test_get_vertical_metrics_spec_default_fallback() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.cid_vertical_metrics = None;
        f.cid_default_vertical_metrics = VerticalMetrics::SPEC_DEFAULT;
    });
    assert_eq!(font.get_vertical_metrics(0x4E00), VerticalMetrics::SPEC_DEFAULT);
    assert_eq!(VerticalMetrics::SPEC_DEFAULT.w1y, -1000.0);
    assert_eq!(VerticalMetrics::SPEC_DEFAULT.v_x, 500.0);
    assert_eq!(VerticalMetrics::SPEC_DEFAULT.v_y, 880.0);
}

#[test]
fn test_shift_jis_single_byte_ascii() {
    assert_eq!(shift_jis_to_unicode(0x41), Some('A'));
    assert_eq!(shift_jis_to_unicode(0x20), Some(' '));
}

#[test]
fn test_shift_jis_two_byte_katakana() {
    assert_eq!(shift_jis_to_unicode(0x8341), Some('ア'));
}

#[test]
fn test_shift_jis_invalid() {
    assert_eq!(shift_jis_to_unicode(0xFFFF), None);
}

#[test]
fn test_standard_encoding_lookup_standard_encoding_ascii() {
    assert_eq!(
        standard_encoding_lookup("StandardEncoding", b'A'),
        Some("A".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("StandardEncoding", b' '),
        Some(" ".to_string())
    );
}

#[test]
fn test_standard_encoding_lookup_standard_encoding_extended() {
    assert_eq!(
        standard_encoding_lookup("StandardEncoding", 0xAE),
        Some("\u{FB01}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("StandardEncoding", 0xD0),
        Some("\u{2014}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("StandardEncoding", 0xA1),
        Some("\u{00A1}".to_string())
    );
}

#[test]
fn test_standard_encoding_lookup_standard_encoding_unmapped() {
    assert_eq!(standard_encoding_lookup("StandardEncoding", 0x00), None);
    assert_eq!(standard_encoding_lookup("StandardEncoding", 0xB0), None);
}

#[test]
fn test_standard_encoding_lookup_macroman_ascii() {
    assert_eq!(
        standard_encoding_lookup("MacRomanEncoding", b'Z'),
        Some("Z".to_string())
    );
}

#[test]
fn test_standard_encoding_lookup_macroman_extended() {
    assert_eq!(
        standard_encoding_lookup("MacRomanEncoding", 0x80),
        Some("\u{00C4}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("MacRomanEncoding", 0xD0),
        Some("\u{2013}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("MacRomanEncoding", 0xCA),
        Some("\u{00A0}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("MacRomanEncoding", 0xF0),
        Some("\u{F8FF}".to_string())
    );
}

#[test]
fn test_standard_encoding_lookup_macroman_unmapped() {
    assert_eq!(standard_encoding_lookup("MacRomanEncoding", 0x00), None);
}

#[test]
fn test_standard_encoding_lookup_winansi_extended() {
    assert_eq!(
        standard_encoding_lookup("WinAnsiEncoding", 0x80),
        Some("\u{20AC}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("WinAnsiEncoding", 0x96),
        Some("\u{2013}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("WinAnsiEncoding", 0xA0),
        Some("\u{00A0}".to_string())
    );
}

#[test]
fn test_standard_encoding_lookup_winansi_undefined_holes() {
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", 0x81), None);
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", 0x8D), None);
}

#[test]
fn test_standard_encoding_lookup_pdfdoc() {
    assert_eq!(
        standard_encoding_lookup("PDFDocEncoding", 0x80),
        Some("\u{2022}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("PDFDocEncoding", 0x84),
        Some("\u{2014}".to_string())
    );
    assert_eq!(standard_encoding_lookup("PDFDocEncoding", b'B'), Some("B".to_string()));
}

#[test]
fn test_standard_encoding_lookup_unknown_encoding() {
    assert_eq!(
        standard_encoding_lookup("SomeWeirdEncoding", b'X'),
        Some("X".to_string())
    );
    assert_eq!(standard_encoding_lookup("SomeWeirdEncoding", 0x01), None);
    assert_eq!(standard_encoding_lookup("SomeWeirdEncoding", 0x80), None);
}

#[test]
fn test_pdfdoc_encoding_ascii_range() {
    assert_eq!(pdfdoc_encoding_lookup(0x00), Some('\0'));
    assert_eq!(pdfdoc_encoding_lookup(0x41), Some('A'));
    assert_eq!(pdfdoc_encoding_lookup(0x7F), Some('\x7F'));
}

#[test]
fn test_pdfdoc_encoding_special_range() {
    assert_eq!(pdfdoc_encoding_lookup(0x80), Some('\u{2022}'));
    assert_eq!(pdfdoc_encoding_lookup(0x85), Some('\u{2013}'));
    assert_eq!(pdfdoc_encoding_lookup(0x93), Some('\u{FB01}'));
    assert_eq!(pdfdoc_encoding_lookup(0x94), Some('\u{FB02}'));
    assert_eq!(pdfdoc_encoding_lookup(0x92), Some('\u{2122}'));
}

#[test]
fn test_pdfdoc_encoding_undefined() {
    assert_eq!(pdfdoc_encoding_lookup(0x9F), None);
}

#[test]
fn test_pdfdoc_encoding_spacing_diacritics() {
    assert_eq!(pdfdoc_encoding_lookup(0x18), Some('\u{02D8}'));
    assert_eq!(pdfdoc_encoding_lookup(0x1F), Some('\u{02DC}'));
}

#[test]
fn test_pdfdoc_encoding_quotes() {
    assert_eq!(pdfdoc_encoding_lookup(0x8D), Some('\u{201C}'));
    assert_eq!(pdfdoc_encoding_lookup(0x8E), Some('\u{201D}'));
}

#[test]
fn test_pdfdoc_encoding_latin1_range() {
    assert_eq!(pdfdoc_encoding_lookup(0xA0), Some('\u{20AC}'));
    assert_eq!(pdfdoc_encoding_lookup(0xFF), Some('\u{00FF}'));
}

#[test]
fn test_symbol_encoding_greek_lowercase() {
    assert_eq!(symbol_encoding_lookup(0x61), Some('α'));
    assert_eq!(symbol_encoding_lookup(0x62), Some('β'));
    assert_eq!(symbol_encoding_lookup(0x67), Some('γ'));
    assert_eq!(symbol_encoding_lookup(0x72), Some('ρ'));
    assert_eq!(symbol_encoding_lookup(0x77), Some('ω'));
}

#[test]
fn test_symbol_encoding_greek_uppercase() {
    assert_eq!(symbol_encoding_lookup(0x44), Some('Δ'));
    assert_eq!(symbol_encoding_lookup(0x53), Some('Σ'));
    assert_eq!(symbol_encoding_lookup(0x57), Some('Ω'));
}

#[test]
fn test_symbol_encoding_math_operators() {
    assert_eq!(symbol_encoding_lookup(0xE5), Some('∑'));
    assert_eq!(symbol_encoding_lookup(0xF2), Some('∫'));
    assert_eq!(symbol_encoding_lookup(0xD6), Some('√'));
    assert_eq!(symbol_encoding_lookup(0xB1), Some('±'));
    assert_eq!(symbol_encoding_lookup(0xB9), Some('≠'));
}

#[test]
fn test_symbol_encoding_digits() {
    assert_eq!(symbol_encoding_lookup(0x30), Some('0'));
    assert_eq!(symbol_encoding_lookup(0x39), Some('9'));
}

#[test]
fn test_symbol_encoding_punctuation() {
    assert_eq!(symbol_encoding_lookup(0x20), Some(' '));
    assert_eq!(symbol_encoding_lookup(0x2B), Some('+'));
    assert_eq!(symbol_encoding_lookup(0x2D), Some('−'));
}

/// Check `lookup` against rows of a code chart. Each row starts at its code, and a space
/// other than the one at 0x20 is a code without a glyph.
fn assert_code_chart(lookup: fn(u8) -> Option<char>, rows: &[(u8, &str)]) {
    let mut expected = [None; 256];
    for &(first, row) in rows {
        for (offset, glyph) in row.chars().enumerate() {
            let code = usize::from(first) + offset;
            expected[code] = Some(glyph).filter(|&glyph| glyph != ' ' || code == 0x20);
        }
    }
    for code in 0..=255u8 {
        assert_eq!(lookup(code), expected[usize::from(code)], "code 0x{code:02X}");
    }
}

/// The chart of ISO 32000-1, Annex D.5.
#[test]
fn symbol_encoding_follows_the_standard() {
    assert_code_chart(
        symbol_encoding_lookup,
        &[
            (0x20, " !∀#∃%&∋()∗+,−./"),
            (0x30, "0123456789:;<=>?"),
            (0x40, "≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟ"),
            (0x50, "ΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_"),
            (0x60, "‾αβχδεφγηιϕκλμνο"),
            (0x70, "πθρστυϖωξψζ{|}∼"),
            (0xA0, "€ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓"),
            (0xB0, "°±″≥×∝∂•÷≠≡≈…⏐⎯↵"),
            (0xC0, "ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉"),
            (0xD0, "∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓"),
            (0xE0, "◊〈®©™∑⎛⎜⎝⎡⎢⎣⎧⎨⎩⎪"),
            (0xF0, " 〉∫⌠⎮⌡⎞⎟⎠⎤⎥⎦⎫⎬⎭"),
        ],
    );
}

/// The chart of ISO 32000-1, Annex D.6.
#[test]
fn zapf_dingbats_encoding_follows_the_standard() {
    assert_code_chart(
        zapf_dingbats_encoding_lookup,
        &[
            (0x20, " ✁✂✃✄☎✆✇✈✉☛☞✌✍✎✏"),
            (0x30, "✐✑✒✓✔✕✖✗✘✙✚✛✜✝✞✟"),
            (0x40, "✠✡✢✣✤✥✦✧★✩✪✫✬✭✮✯"),
            (0x50, "✰✱✲✳✴✵✶✷✸✹✺✻✼✽✾✿"),
            (0x60, "❀❁❂❃❄❅❆❇❈❉❊❋●❍■❏"),
            (0x70, "❐❑❒▲▼◆❖◗❘❙❚❛❜❝❞"),
            (0x80, "❨❩❪❫❬❭❮❯❰❱❲❳❴❵"),
            (0xA0, " ❡❢❣❤❥❦❧♣♦♥♠①②③④"),
            (0xB0, "⑤⑥⑦⑧⑨⑩❶❷❸❹❺❻❼❽❾❿"),
            (0xC0, "➀➁➂➃➄➅➆➇➈➉➊➋➌➍➎➏"),
            (0xD0, "➐➑➒➓➔→↔↕➘➙➚➛➜➝➞➟"),
            (0xE0, "➠➡➢➣➤➥➦➧➨➩➪➫➬➭➮➯"),
            (0xF0, " ➱➲➳➴➵➶➷➸➹➺➻➼➽➾"),
        ],
    );
}

#[test]
fn test_symbol_encoding_unmapped() {
    assert_eq!(symbol_encoding_lookup(0x00), None);
    assert_eq!(symbol_encoding_lookup(0x01), None);
}

#[test]
fn test_zapf_dingbats_common() {
    assert_eq!(zapf_dingbats_encoding_lookup(0x20), Some(' '));
    assert_eq!(zapf_dingbats_encoding_lookup(0x21), Some('✁'));
    assert_eq!(zapf_dingbats_encoding_lookup(0x33), Some('✓'));
    assert_eq!(zapf_dingbats_encoding_lookup(0x34), Some('✔'));
    assert_eq!(zapf_dingbats_encoding_lookup(0x48), Some('★'));
}

#[test]
fn test_zapf_dingbats_geometric() {
    assert_eq!(zapf_dingbats_encoding_lookup(0x6C), Some('●'));
    assert_eq!(zapf_dingbats_encoding_lookup(0x6E), Some('■'));
}

/// ZapfDingbats circled-digit ranges (Annex D.6); codes in hex of the
/// spec's octal CODE column.
#[test]
fn test_zapf_dingbats_circled_digits() {
    assert_eq!(zapf_dingbats_encoding_lookup(0xAC), Some('\u{2460}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xB5), Some('\u{2469}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xB6), Some('\u{2776}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xBF), Some('\u{277F}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xC0), Some('\u{2780}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xC9), Some('\u{2789}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xCA), Some('\u{278A}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xD3), Some('\u{2793}'));
}

/// ZapfDingbats arrow ranges (Annex D.6, octal 324–376).
#[test]
fn test_zapf_dingbats_arrows() {
    assert_eq!(zapf_dingbats_encoding_lookup(0xD4), Some('\u{2794}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xD5), Some('\u{2192}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xD8), Some('\u{2798}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xEF), Some('\u{27AF}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xF0), None);
    assert_eq!(zapf_dingbats_encoding_lookup(0xF1), Some('\u{27B1}'));
    assert_eq!(zapf_dingbats_encoding_lookup(0xFE), Some('\u{27BE}'));
}

#[test]
fn test_zapf_dingbats_unmapped() {
    assert_eq!(zapf_dingbats_encoding_lookup(0x00), None);
    assert_eq!(zapf_dingbats_encoding_lookup(0xFF), None);
}

#[test]
fn test_glyph_name_to_unicode_tex_math() {
    assert_eq!(glyph_name_to_unicode("square"), Some('\u{25A1}'));
    assert_eq!(glyph_name_to_unicode("emptyset"), Some('\u{2205}'));
    assert_eq!(glyph_name_to_unicode("infty"), Some('\u{221E}'));
    assert_eq!(glyph_name_to_unicode("nabla"), Some('\u{2207}'));
    assert_eq!(glyph_name_to_unicode("forall"), Some('\u{2200}'));
    assert_eq!(glyph_name_to_unicode("checkmark"), Some('\u{2713}'));
}

#[test]
fn test_glyph_name_to_unicode_underscore_compound() {
    assert_eq!(glyph_name_to_unicode("f_f"), Some('f'));
    assert_eq!(glyph_name_to_unicode("T_h"), Some('T'));
}

#[test]
fn test_glyph_name_to_unicode_uni_format_edge_cases() {
    assert_eq!(glyph_name_to_unicode("uni004"), None);
    assert_eq!(glyph_name_to_unicode("uniZZZZ"), None);
}

#[test]
fn test_glyph_name_to_unicode_u_format_long() {
    assert_eq!(glyph_name_to_unicode("u1F600"), Some('\u{1F600}'));
}

#[test]
fn test_glyph_name_to_unicode_string_simple() {
    assert_eq!(glyph_name_to_unicode_string("A"), Some("A".to_string()));
}

#[test]
fn test_glyph_name_to_unicode_string_compound_ff() {
    assert_eq!(glyph_name_to_unicode_string("f_f"), Some("ff".to_string()));
    for (name, letters) in [
        ("f_f_i", "ffi"),
        ("f_i", "fi"),
        ("f_l", "fl"),
        ("f_f_l", "ffl"),
        ("s_t", "st"),
    ] {
        assert_eq!(glyph_name_to_unicode_string(name), Some(letters.to_string()), "{name}");
    }
}

#[test]
fn test_glyph_name_to_unicode_string_compound_all_known() {
    assert_eq!(glyph_name_to_unicode_string("T_h"), Some("Th".to_string()));
}

#[test]
fn test_glyph_name_to_unicode_string_compound_unknown_part() {
    // "f_unknownglyph" — glyph_name_to_unicode finds 'f' (first component via underscore rule)
    // So it returns Some("f") not None ~keep
    assert_eq!(glyph_name_to_unicode_string("f_unknownglyph"), Some("f".to_string()));
}

#[test]
fn test_glyph_name_to_unicode_string_totally_unknown_compound() {
    assert_eq!(glyph_name_to_unicode_string("xyzzy_plugh"), None);
}

#[test]
fn test_glyph_name_to_unicode_string_unknown() {
    assert_eq!(glyph_name_to_unicode_string("totallyunknown"), None);
}

// =========================================================================
// Unified AGL fallback chain
//
// A robust ToUnicode + embedded-cmap + AGL fallback chain lives in
// `src/fonts/character_mapper.rs::glyph_name_to_unicode`, but the original
// full-document Type0 / Identity-H call site at
// `font_dict.rs::Font::char_code_to_unicode` was the only consumer. Simple
// fonts, Type1 / CFF embedded encodings, and `/Differences` arrays still
// routed through this `font_dict::glyph_name_to_unicode` entry, which
// lacked the newer chain's variant-suffix stripping (`.alt`, `.sc`,
// `.001`). delegates to the unified chain as a final fallback so
// all callers — including any future inline-image font-resolution path
// (PDF spec §8.9.7) — share the same behaviour.
// ========================================================================= ~keep

#[test]
fn glyph_name_with_variant_suffix_resolves_via_unified_chain() {
    // Subset fonts append stylistic-variant tags (`.sc`, `.alt`, `.001`)
    // to the canonical glyph name. The chain strips the suffix
    // returns the base codepoint; this entry now picks that up too. ~keep
    assert_eq!(glyph_name_to_unicode("A.sc"), Some('A'));
    assert_eq!(glyph_name_to_unicode("bullet.alt"), Some('\u{2022}'));
    assert_eq!(glyph_name_to_unicode("fi.001"), Some('\u{FB01}'));
    assert_eq!(glyph_name_to_unicode("xyzzy.sc"), None);
}

#[test]
fn glyph_name_string_with_variant_suffix_resolves_via_unified_chain() {
    assert_eq!(glyph_name_to_unicode_string("A.sc"), Some("A".to_string()));
    assert_eq!(glyph_name_to_unicode_string("bullet.alt"), Some("\u{2022}".to_string()));
    assert_eq!(glyph_name_to_unicode_string("fi.001"), Some("\u{FB01}".to_string()));
}

#[test]
fn unified_chain_does_not_regress_existing_lookups() {
    assert_eq!(glyph_name_to_unicode("A"), Some('A'));
    assert_eq!(glyph_name_to_unicode("space"), Some(' '));
    assert_eq!(glyph_name_to_unicode("bullet"), Some('\u{2022}'));
    assert_eq!(glyph_name_to_unicode("fi"), Some('\u{FB01}'));
    assert_eq!(glyph_name_to_unicode("uni2022"), Some('\u{2022}'));
    assert_eq!(glyph_name_to_unicode("u1F600"), Some('\u{1F600}'));
    assert_eq!(glyph_name_to_unicode("totallyunknown"), None);
}

#[test]
fn test_is_ligature_char_all_variants() {
    assert!(is_ligature_char('\u{FB00}'));
    assert!(is_ligature_char('\u{FB01}'));
    assert!(is_ligature_char('\u{FB02}'));
    assert!(is_ligature_char('\u{FB03}'));
    assert!(is_ligature_char('\u{FB04}'));
    assert!(is_ligature_char('\u{FB05}'));
    assert!(is_ligature_char('\u{FB06}'));
    assert!(!is_ligature_char('A'));
    assert!(!is_ligature_char(' '));
}

#[test]
fn test_expand_ligature_char_all_variants() {
    assert_eq!(expand_ligature_char('\u{FB00}'), Some("ff"));
    assert_eq!(expand_ligature_char('\u{FB01}'), Some("fi"));
    assert_eq!(expand_ligature_char('\u{FB02}'), Some("fl"));
    assert_eq!(expand_ligature_char('\u{FB03}'), Some("ffi"));
    assert_eq!(expand_ligature_char('\u{FB04}'), Some("ffl"));
    assert_eq!(expand_ligature_char('\u{FB05}'), Some("st"));
    assert_eq!(expand_ligature_char('\u{FB06}'), Some("st"));
    assert_eq!(expand_ligature_char('x'), None);
}

#[test]
fn test_get_glyph_width_simple_font_widths_array() {
    let font = make_font(|f| {
        f.widths = Some(vec![200.0, 300.0, 400.0, 500.0]);
        f.first_char = Some(65);
        f.last_char = Some(68);
        f.default_width = 600.0;
    });
    assert_eq!(font.get_glyph_width(65), 200.0);
    assert_eq!(font.get_glyph_width(66), 300.0);
    assert_eq!(font.get_glyph_width(67), 400.0);
    assert_eq!(font.get_glyph_width(68), 500.0);
    assert_eq!(font.get_glyph_width(64), 600.0);
    assert_eq!(font.get_glyph_width(69), 600.0);
}

#[test]
fn test_get_glyph_width_below_first_char() {
    let font = make_font(|f| {
        f.widths = Some(vec![250.0]);
        f.first_char = Some(100);
        f.last_char = Some(100);
        f.default_width = 777.0;
    });
    assert_eq!(font.get_glyph_width(50), 777.0);
}

#[test]
fn test_get_glyph_width_no_widths_no_cid() {
    let font = make_font(|f| {
        f.default_width = 550.0;
    });
    assert_eq!(font.get_glyph_width(65), 550.0);
}

#[test]
fn test_get_space_glyph_width_from_array() {
    let font = make_font(|f| {
        f.widths = Some(vec![250.0]);
        f.first_char = Some(32);
        f.last_char = Some(32);
    });
    assert_eq!(font.get_space_glyph_width(), 250.0);
}

#[test]
fn test_get_space_glyph_width_default() {
    let font = make_font(|f| {
        f.default_width = 333.0;
    });
    assert_eq!(font.get_space_glyph_width(), 333.0);
}

#[test]
fn should_not_use_missing_subset_glyph_width_as_space_advance_gh2303() {
    let font = make_font(|font| {
        font.subtype = "TrueType".to_owned();
        font.base_font = "ABCDEF+SubsetProportional".to_owned();
        font.widths = Some(vec![600.0; 58]);
        font.first_char = Some(33);
        font.last_char = Some(90);
        font.default_width = 550.0;
    });
    assert_eq!(font.get_glyph_width(32), 550.0);
    assert_eq!(font.get_space_glyph_width(), 250.0);
}

#[test]
fn should_preserve_explicit_and_fixed_pitch_space_advances_gh2303() {
    let explicit = make_font(|font| {
        font.widths = Some(vec![700.0]);
        font.first_char = Some(32);
        font.last_char = Some(32);
    });
    assert_eq!(explicit.get_space_glyph_width(), 700.0);
    let fixed = make_font(|font| {
        font.widths = Some(vec![600.0; 58]);
        font.first_char = Some(33);
        font.last_char = Some(90);
        font.flags = Some(1);
        font.default_width = 600.0;
    });
    assert_eq!(fixed.get_space_glyph_width(), 600.0);
}

#[test]
fn test_normalize_cjk_radical_forms() {
    assert_eq!(normalize_cjk_radical_forms("⽋点"), "欠点");
    assert_eq!(normalize_cjk_radical_forms("⽴⾮⾔⾦"), "立非言金");
    // CJK Radicals Supplement (U+2E80–2EFF) → unified ideograph. NFKC has
    // no decomposition for these, which is why the mapping is Unicode's
    // Equivalent_Unified_Ideograph property instead. ~keep
    assert_eq!(normalize_cjk_radical_forms("\u{2ED8}"), "青");
    assert_eq!(normalize_cjk_radical_forms("\u{2EEB}"), "斉");
    assert_eq!(normalize_cjk_radical_forms("\u{2EC4}空"), "西空");
    assert_eq!(normalize_cjk_radical_forms("\u{2E80}"), "\u{2E80}");
    assert_eq!(normalize_cjk_radical_forms("実⽴確率"), "実立確率");
    assert_eq!(normalize_cjk_radical_forms("欠点０１２"), "欠点０１２");
    assert_eq!(normalize_cjk_radical_forms("hello"), "hello");
}

#[test]
fn test_is_symbolic_flag_set() {
    let font = make_font(|f| {
        f.flags = Some(0x04);
    });
    assert!(font.is_symbolic());
}

#[test]
fn test_is_symbolic_flag_not_set() {
    let font = make_font(|f| {
        f.flags = Some(0x20);
    });
    assert!(!font.is_symbolic());
}

#[test]
fn test_is_symbolic_no_flags_symbol_name() {
    let font = make_font(|f| {
        f.base_font = "Symbol".to_string();
    });
    assert!(font.is_symbolic());
}

#[test]
fn test_is_symbolic_no_flags_zapf_name() {
    let font = make_font(|f| {
        f.base_font = "ZapfDingbats".to_string();
    });
    assert!(font.is_symbolic());
}

#[test]
fn test_is_symbolic_no_flags_normal_name() {
    let font = make_font(|f| {
        f.base_font = "Helvetica".to_string();
    });
    assert!(!font.is_symbolic());
}

#[test]
fn test_get_encoded_char_custom() {
    let mut map = HashMap::new();
    map.insert(0x41, 'X');
    map.insert(0x42, 'Y');
    let font = make_font(|f| {
        f.encoding = Encoding::Custom(map);
    });
    assert_eq!(font.get_encoded_char(0x41), Some('X'));
    assert_eq!(font.get_encoded_char(0x42), Some('Y'));
    assert_eq!(font.get_encoded_char(0x43), None);
}

#[test]
fn test_get_encoded_char_standard_ascii() {
    let font = make_font(|f| {
        f.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
    });
    assert_eq!(font.get_encoded_char(0x41), Some('A'));
    assert_eq!(font.get_encoded_char(0x20), Some(' '));
    assert_eq!(font.get_encoded_char(0x80), None);
}

#[test]
fn test_get_encoded_char_identity_ascii() {
    let font = make_font(|f| {
        f.encoding = Encoding::Identity;
    });
    assert_eq!(font.get_encoded_char(0x41), Some('A'));
    assert_eq!(font.get_encoded_char(0x80), None);
}

#[test]
fn test_has_custom_encoding_true() {
    let font = make_font(|f| {
        f.encoding = Encoding::Custom(HashMap::new());
    });
    assert!(font.has_custom_encoding());
}

#[test]
fn test_has_custom_encoding_false_standard() {
    let font = make_font(|_| {});
    assert!(!font.has_custom_encoding());
}

#[test]
fn test_has_custom_encoding_false_identity() {
    let font = make_font(|f| {
        f.encoding = Encoding::Identity;
    });
    assert!(!font.has_custom_encoding());
}

#[test]
fn test_char_to_unicode_symbol_font() {
    let font = make_font(|f| {
        f.base_font = "Symbol".to_string();
        f.flags = Some(0x04);
        f.encoding = Encoding::Standard("SymbolicBuiltIn".to_string());
    });
    assert_eq!(font.char_to_unicode(0x61), Some("α".to_string()));
    assert_eq!(font.char_to_unicode(0xB4), Some("×".to_string()));
    assert_eq!(font.char_to_unicode(0x53), Some("Σ".to_string()));
    assert_eq!(font.char_to_unicode(0xF2), Some("∫".to_string()));
}

#[test]
fn test_char_to_unicode_zapfdingbats_font() {
    let font = make_font(|f| {
        f.base_font = "ZapfDingbats".to_string();
        f.flags = Some(0x04);
        f.encoding = Encoding::Standard("SymbolicBuiltIn".to_string());
    });
    assert_eq!(font.char_to_unicode(0x33), Some("✓".to_string()));
    assert_eq!(font.char_to_unicode(0x48), Some("★".to_string()));
}

/// The charts describe the standard fonts. Another font with such a word in its name keeps what
/// its embedded program says.
#[test]
fn only_the_standard_symbol_fonts_put_their_chart_before_the_embedded_program() {
    let symbolic = |base_font: &str, overrides: &dyn Fn(&mut FontInfo)| {
        make_font(|f| {
            f.base_font = base_font.to_string();
            f.flags = Some(0x04);
            f.encoding = Encoding::Standard("SymbolicBuiltIn".to_string());
            overrides(f);
        })
    };
    // A TrueType font whose glyph 0xB8 is a diamond, by a Unicode cmap.
    let unicode_cmap = |f: &mut FontInfo| {
        f.subtype = "TrueType".to_string();
        f.is_truetype_font = true;
        f.embedded_font_data = Some(Arc::new(truetype_program_with_cmap(0x25C6, 0xB8)));
    };
    // The same font with a (3,0) cmap, which only says that code 0xB8 draws glyph 0xB8.
    let symbol_cmap = |f: &mut FontInfo| {
        unicode_cmap(f);
        let mut program = truetype_program_with_cmap(0xF0B8, 0xB8);
        program[35] = 0;
        f.embedded_font_data = Some(Arc::new(program));
    };
    // A Type 1 font whose program names the glyphs of these codes.
    let glyph_names = |f: &mut FontInfo| {
        f.embedded_font_data = Some(Arc::new(vec![0; 64]));
        f.encoding = Encoding::Custom(HashMap::from([(0xB8, '\u{25C6}'), (0xA1, 'A')]));
    };

    for (base_font, own) in [
        ("Geosymbol", true),
        ("ABCDEF+Geosymbol", true),
        ("ABCDEF+Symbol-Geometric", true),
        ("Symbol,Geometric", true),
        ("Symbol", false),
        ("ABCDEF+Symbol", false),
        ("ABCDEF+SymbolMT", false),
        ("Symbol,Bold", false),
        ("ABCDEF+SymbolMT-BoldItalic", false),
    ] {
        let expected = Some(if own { "\u{25C6}" } else { "÷" }.to_string());
        assert_eq!(
            symbolic(base_font, &unicode_cmap).char_to_unicode(0xB8),
            expected,
            "{base_font}"
        );
        assert_eq!(
            symbolic(base_font, &glyph_names).char_to_unicode(0xB8),
            expected,
            "{base_font}"
        );
        assert_eq!(
            symbolic(base_font, &symbol_cmap).char_to_unicode(0xB8).as_deref(),
            Some("÷"),
            "{base_font}"
        );
        // A code the program does not map.
        assert_eq!(
            symbolic(base_font, &unicode_cmap).char_to_unicode(0x61).as_deref(),
            Some("α"),
            "{base_font}"
        );
    }
    for (base_font, expected) in [("ABCDEF+ZapfHumanist601BT-Roman", "A"), ("ABCDEF+ZapfDingbats", "❡")] {
        assert_eq!(
            symbolic(base_font, &glyph_names).char_to_unicode(0xA1).as_deref(),
            Some(expected),
            "{base_font}"
        );
    }
}

#[test]
fn test_char_to_unicode_ligature_fallback_expansion() {
    let font = make_font(|f| {
        f.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
    });
    assert_eq!(font.char_to_unicode(0xFB01), Some("fi".to_string()));
    assert_eq!(font.char_to_unicode(0xFB03), Some("ffi".to_string()));
}

#[test]
fn test_char_to_unicode_custom_encoding_with_ligature() {
    let mut custom = HashMap::new();
    custom.insert(0x01, '\u{FB01}');
    let font = make_font(|f| {
        f.encoding = Encoding::Custom(custom);
    });
    assert_eq!(font.char_to_unicode(0x01), Some("fi".to_string()));
}

#[test]
fn test_char_to_unicode_custom_encoding_multi_char_map() {
    let font = make_font(|f| {
        f.encoding = Encoding::Custom(HashMap::new());
        f.multi_char_map.insert(0x01, "ff".to_string());
    });
    assert_eq!(font.char_to_unicode(0x01), Some("ff".to_string()));
}

#[test]
fn test_char_to_unicode_tounicode_fffd_fallback() {
    // A ToUnicode mapping to U+FFFD means the font author explicitly declared
    // "no Unicode equivalent" for this code. Per Fix B (§9.10.2) the function
    // must return U+FFFD and NOT fall through to the encoding-based path. ~keep
    let cmap_data = b"beginbfchar\n<0041> <FFFD>\nendbfchar";
    let font = make_font(|f| {
        f.to_unicode = Some(LazyCMap::new(cmap_data.to_vec()));
        f.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
    });
    assert_eq!(font.char_to_unicode(0x41), Some("\u{FFFD}".to_string()));
}

#[test]
fn test_char_to_unicode_tounicode_control_char_fallback() {
    // A ToUnicode mapping to a C0 control character is filtered by Fix B.
    // The function must return U+FFFD and NOT fall through to the encoding. ~keep
    let cmap_data = b"beginbfchar\n<0041> <0001>\nendbfchar";
    let font = make_font(|f| {
        f.to_unicode = Some(LazyCMap::new(cmap_data.to_vec()));
        f.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
    });
    assert_eq!(font.char_to_unicode(0x41), Some("\u{FFFD}".to_string()));
}

#[test]
fn test_char_to_unicode_type0_identity_h_with_sysinfo() {
    let font = make_font(|f| {
        f.base_font = "CIDFont+F1".to_string();
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Identity-H".to_string());
        f.cid_system_info = Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Identity".to_string(),
            supplement: 0,
        });
        f.cid_to_gid_map = Some(CIDToGIDMap::Identity);
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x4E2D), Some("\u{4E2D}".to_string()));
}

#[test]
fn test_char_to_unicode_type0_identity_h_no_sysinfo() {
    let font = make_font(|f| {
        f.base_font = "CIDFont+F2".to_string();
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Identity-H".to_string());
    });
    assert_eq!(font.char_to_unicode(0x42), Some("B".to_string()));
}

#[test]
fn test_char_to_unicode_type0_identity_encoding_cid_as_unicode() {
    let font = make_font(|f| {
        f.base_font = "MyCIDFont".to_string();
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

#[test]
fn test_char_to_unicode_type0_identity_encoding_control_char() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
    });
    let result = font.char_to_unicode(0x01);
    assert_eq!(result, Some("\u{FFFD}".to_string()));
}

#[test]
fn test_char_to_unicode_simple_font_identity() {
    let font = make_font(|f| {
        f.subtype = "Type1".to_string();
        f.encoding = Encoding::Identity;
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x263A), Some("☺".to_string()));
}

#[test]
fn test_char_to_unicode_truetype_standard_encoding_ascii() {
    let font = make_font(|f| {
        f.subtype = "TrueType".to_string();
        f.encoding = Encoding::Standard("StandardEncoding".to_string());
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

#[test]
fn test_char_to_unicode_macroman_extended() {
    let font = make_font(|f| {
        f.encoding = Encoding::Standard("MacRomanEncoding".to_string());
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x80), Some("\u{00C4}".to_string()));
}

#[test]
fn test_get_font_weight_demibold() {
    let font = make_font(|f| {
        f.base_font = "MyFont-DemiBold".to_string();
    });
    assert_eq!(font.get_font_weight(), FontWeight::SemiBold);
}

#[test]
fn test_get_font_weight_heavy() {
    let font = make_font(|f| {
        f.base_font = "MyFont-Heavy".to_string();
    });
    assert_eq!(font.get_font_weight(), FontWeight::Black);
}

#[test]
fn test_get_font_weight_ultrabold() {
    let font = make_font(|f| {
        f.base_font = "MyFont-UltraBold".to_string();
    });
    assert_eq!(font.get_font_weight(), FontWeight::ExtraBold);
}

#[test]
fn test_get_font_weight_ultralight() {
    let font = make_font(|f| {
        f.base_font = "MyFont-UltraLight".to_string();
    });
    assert_eq!(font.get_font_weight(), FontWeight::ExtraLight);
}

#[test]
fn test_get_byte_to_char_table_basic() {
    let font = make_font(|f| {
        f.encoding = Encoding::Standard("WinAnsiEncoding".to_string());
    });
    let table = font.get_byte_to_char_table();
    assert_eq!(table[0x41], 'A');
    assert_eq!(table[0x20], ' ');
    assert_eq!(table[0x01], '\0');
}

#[test]
fn test_get_byte_to_char_table_tab_newline_passthrough() {
    let font = make_font(|f| {
        let mut custom = HashMap::new();
        custom.insert(0x09u8, '\t');
        custom.insert(0x0Au8, '\n');
        custom.insert(0x0Du8, '\r');
        f.encoding = Encoding::Custom(custom);
    });
    let table = font.get_byte_to_char_table();
    assert_eq!(table[0x09], '\t');
    assert_eq!(table[0x0A], '\n');
    assert_eq!(table[0x0D], '\r');
}

#[test]
fn test_get_byte_to_width_table_basic() {
    let font = make_font(|f| {
        f.widths = Some(vec![200.0, 300.0, 400.0]);
        f.first_char = Some(65);
        f.default_width = 500.0;
    });
    let table = font.get_byte_to_width_table();
    assert_eq!(table[65], 200.0);
    assert_eq!(table[66], 300.0);
    assert_eq!(table[67], 400.0);
    assert_eq!(table[0], 500.0);
    assert_eq!(table[100], 500.0);
}

#[test]
fn test_public_byte_width_table_preserves_authored_zero() {
    let font = make_font(|font| {
        font.base_font = "Helvetica".to_string();
        font.subtype = "Type1".to_string();
        font.widths = Some(vec![0.0]);
        font.first_char = Some(65);
        font.last_char = Some(65);
    });
    assert_eq!(font.get_glyph_width(65), 0.0);
    assert_eq!(font.get_byte_to_width_table()[65], 0.0);
}

#[test]
fn test_get_byte_to_width_table_no_widths() {
    let font = make_font(|f| {
        f.default_width = 600.0;
    });
    let table = font.get_byte_to_width_table();
    for &w in table.iter() {
        assert_eq!(w, 600.0);
    }
}

#[test]
fn test_lookup_predefined_cmap_ordering_fallback_gb1() {
    let sysinfo = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "GB1".to_string(),
        supplement: 2,
    });
    assert_eq!(lookup_predefined_cmap("SomeCustomCMap", &sysinfo, 34), Some(0x41));
}

#[test]
fn test_lookup_predefined_cmap_ordering_fallback_japan1() {
    let sysinfo = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Japan1".to_string(),
        supplement: 4,
    });
    assert_eq!(lookup_predefined_cmap("CustomJapanCMap", &sysinfo, 34), Some(0x41));
}

#[test]
fn test_lookup_predefined_cmap_ordering_fallback_cns1() {
    let sysinfo = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "CNS1".to_string(),
        supplement: 3,
    });
    assert_eq!(lookup_predefined_cmap("CustomCNSCMap", &sysinfo, 34), Some(0x41));
}

#[test]
fn test_lookup_predefined_cmap_ordering_fallback_korea1() {
    let sysinfo = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Korea1".to_string(),
        supplement: 1,
    });
    assert_eq!(lookup_predefined_cmap("CustomKoreaCMap", &sysinfo, 34), Some(0x41));
}

#[test]
fn test_lookup_predefined_cmap_unknown_ordering() {
    let sysinfo = Some(CIDSystemInfo {
        registry: "Custom".to_string(),
        ordering: "Unknown".to_string(),
        supplement: 0,
    });
    assert_eq!(lookup_predefined_cmap("AnyCMap", &sysinfo, 34), None);
}

#[test]
fn test_truetype_cmap_not_truetype() {
    let font = make_font(|f| {
        f.is_truetype_font = false;
        f.embedded_font_data = None;
    });
    assert!(font.truetype_cmap().is_none());
}

#[test]
fn test_truetype_cmap_truetype_no_data() {
    let font = make_font(|f| {
        f.is_truetype_font = true;
        f.embedded_font_data = None;
    });
    assert!(font.truetype_cmap().is_none());
}

#[test]
fn test_truetype_cmap_truetype_empty_data() {
    let font = make_font(|f| {
        f.is_truetype_font = true;
        f.embedded_font_data = Some(Arc::new(vec![]));
    });
    assert!(font.truetype_cmap().is_none());
}

#[test]
fn test_truetype_cmap_truetype_invalid_data() {
    let font = make_font(|f| {
        f.is_truetype_font = true;
        f.embedded_font_data = Some(Arc::new(vec![0xFF, 0xFF, 0xFF, 0xFF]));
    });
    assert!(font.truetype_cmap().is_none());
}

#[test]
fn test_has_truetype_cmap_no_data() {
    let font = make_font(|f| {
        f.is_truetype_font = false;
    });
    assert!(!font.has_truetype_cmap());
}

#[test]
fn test_set_truetype_cmap_to_none() {
    let mut font = make_font(|_| {});
    font.set_truetype_cmap(None);
    assert!(font.truetype_cmap().is_none());
}

#[test]
fn test_cid_to_gid_explicit_empty() {
    let map = CIDToGIDMap::Explicit(vec![]);
    assert_eq!(map.get_gid(0), 0);
    assert_eq!(map.get_gid(100), 100);
}

#[test]
fn test_cid_to_gid_explicit_boundary() {
    let map = CIDToGIDMap::Explicit(vec![99, 88]);
    assert_eq!(map.get_gid(0), 99);
    assert_eq!(map.get_gid(1), 88);
    assert_eq!(map.get_gid(2), 2);
}

#[test]
fn test_cid_to_gid_identity_max() {
    let map = CIDToGIDMap::Identity;
    assert_eq!(map.get_gid(u16::MAX), u16::MAX);
}

#[test]
fn test_char_to_unicode_type0_identity_agl_fallback() {
    let font = make_font(|f| {
        f.base_font = "SubsetFont+F3".to_string();
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
        f.cid_to_gid_map = Some(CIDToGIDMap::Identity);
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

#[test]
fn test_char_to_unicode_type0_rksj() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("90ms-RKSJ-H".to_string());
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

#[test]
fn test_char_to_unicode_type0_identity_v() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Identity-V".to_string());
    });
    assert_eq!(font.char_to_unicode(0x42), Some("B".to_string()));
}

#[test]
fn test_char_to_unicode_unknown_standard_encoding() {
    let font = make_font(|f| {
        f.encoding = Encoding::Standard("SomeRandomEncoding".to_string());
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x80), None);
}

#[test]
fn test_encoding_identity_clone() {
    let enc = Encoding::Identity;
    let enc2 = enc.clone();
    assert!(matches!(enc2, Encoding::Identity));
}

#[test]
fn test_encoding_custom_clone() {
    let mut map = HashMap::new();
    map.insert(1u8, 'X');
    let enc = Encoding::Custom(map);
    let enc2 = enc.clone();
    match enc2 {
        Encoding::Custom(m) => assert_eq!(m.get(&1), Some(&'X')),
        _ => panic!("Wrong encoding type"),
    }
}

#[test]
fn test_encoding_debug() {
    let enc = Encoding::Standard("WinAnsiEncoding".to_string());
    let debug = format!("{:?}", enc);
    assert!(debug.contains("WinAnsiEncoding"));
}

#[test]
fn test_cidsysteminfo_clone() {
    let info = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Japan1".to_string(),
        supplement: 6,
    };
    let info2 = info.clone();
    assert_eq!(info2.registry, "Adobe");
    assert_eq!(info2.ordering, "Japan1");
    assert_eq!(info2.supplement, 6);
}

#[test]
fn test_cidsysteminfo_debug() {
    let info = CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "GB1".to_string(),
        supplement: 2,
    };
    let debug = format!("{:?}", info);
    assert!(debug.contains("Adobe"));
    assert!(debug.contains("GB1"));
}

#[test]
fn test_cidtogidmap_clone() {
    let map = CIDToGIDMap::Explicit(vec![1, 2, 3]);
    let map2 = map.clone();
    assert_eq!(map2.get_gid(0), 1);
}

#[test]
fn test_cidtogidmap_debug() {
    let map = CIDToGIDMap::Identity;
    let debug = format!("{:?}", map);
    assert!(debug.contains("Identity"));
}

#[test]
fn test_char_to_unicode_type0_identity_large_cid() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
        f.cid_to_gid_map = Some(CIDToGIDMap::Identity);
    });
    assert_eq!(font.char_to_unicode(0x10000), Some("\u{10000}".to_string()));
    // But a CID that maps to a control character should return FFFD ~keep
    assert_eq!(font.char_to_unicode(0x01), Some("\u{FFFD}".to_string()));
}

#[test]
fn test_char_to_unicode_type0_predefined_cmap_japan1() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Identity;
        f.cid_system_info = Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Japan1".to_string(),
            supplement: 4,
        });
    });
    assert_eq!(font.char_to_unicode(843), Some("\u{3042}".to_string()));
}

#[test]
fn test_gid_to_standard_glyph_name_boundary_values() {
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x20), Some("space"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x7E), Some("asciitilde"));
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x1F), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0x7F), None);
    assert_eq!(FontInfo::gid_to_standard_glyph_name(0xFF), Some("ydieresis"));
}

#[test]
fn test_glyph_name_to_unicode_math_symbols() {
    assert_eq!(glyph_name_to_unicode("infinity"), Some('∞'));
    assert_eq!(glyph_name_to_unicode("notequal"), Some('≠'));
    assert_eq!(glyph_name_to_unicode("lessequal"), Some('≤'));
    assert_eq!(glyph_name_to_unicode("greaterequal"), Some('≥'));
}

#[test]
fn test_glyph_name_to_unicode_german_sharp_s() {
    assert_eq!(glyph_name_to_unicode("germandbls"), Some('ß'));
}

#[test]
fn test_glyph_name_to_unicode_copyright_registered() {
    assert_eq!(glyph_name_to_unicode("copyright"), Some('©'));
    assert_eq!(glyph_name_to_unicode("registered"), Some('®'));
    assert_eq!(glyph_name_to_unicode("trademark"), Some('™'));
}

#[test]
fn test_char_to_unicode_type0_identity_h_cjk_ordering() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("Identity-H".to_string());
        f.cid_system_info = Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Japan1".to_string(),
            supplement: 4,
        });
    });
    assert_eq!(font.char_to_unicode(843), Some("\u{3042}".to_string()));
}

#[test]
fn test_char_to_unicode_type0_ucs2_encoding() {
    let font = make_font(|f| {
        f.subtype = "Type0".to_string();
        f.encoding = Encoding::Standard("UniJIS-UCS2-H".to_string());
        f.cid_system_info = Some(CIDSystemInfo {
            registry: "Adobe".to_string(),
            ordering: "Identity".to_string(),
            supplement: 0,
        });
    });
    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
}

#[test]
fn test_standard_encoding_winansi_control_range() {
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", 0x00), None);
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", 0x01), None);
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", 0x1F), None);
}

#[test]
fn test_standard_encoding_winansi_full_extended() {
    assert_eq!(
        standard_encoding_lookup("WinAnsiEncoding", 0x85),
        Some("\u{2026}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("WinAnsiEncoding", 0x99),
        Some("\u{2122}".to_string())
    );
    assert_eq!(
        standard_encoding_lookup("WinAnsiEncoding", 0xFF),
        Some("\u{00FF}".to_string())
    );
}

#[test]
fn test_wrap_cff_in_opentype_header() {
    let cff = vec![1, 0, 4, 1, 0, 0, 0, 0];
    let otf = super::super::wrap_cff_in_opentype(&cff);

    assert_eq!(&otf[0..4], b"OTTO");
    assert_eq!(u16::from_be_bytes([otf[4], otf[5]]), 4);
    assert!(otf.windows(cff.len()).any(|w| w == &cff[..]));
}

#[test]
fn test_wrap_cff_in_opentype_contains_required_tables() {
    let cff = vec![1, 0, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    let otf = super::super::wrap_cff_in_opentype(&cff);

    // Check all 4 required table tags exist in the table directory
    // Table directory starts at offset 12, each record is 16 bytes ~keep
    let mut found_tables = Vec::new();
    for i in 0..4 {
        let offset = 12 + i * 16;
        let tag = std::str::from_utf8(&otf[offset..offset + 4]).unwrap_or("????");
        found_tables.push(tag.to_string());
    }
    found_tables.sort();
    assert_eq!(found_tables, vec!["CFF ", "head", "hhea", "maxp"]);
}

#[test]
fn test_wrap_cff_in_opentype_parseable() {
    let cff = vec![1, 0, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let otf = super::super::wrap_cff_in_opentype(&cff);

    let result = skrifa::raw::FontRef::new(&otf);
    // May fail on CFF content but should not panic on table parsing
    // The fact that it doesn't panic is the test ~keep
    let _ = result;
}

#[test]
fn test_standard_font_width_times_roman() {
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

    assert_eq!(font.get_glyph_width(65), 722.0);
    assert_eq!(font.get_glyph_width(105), 278.0);
    assert_eq!(font.get_glyph_width(32), 250.0);
    assert_eq!(font.get_glyph_width(109), 778.0);
}

#[test]
fn test_standard_font_width_courier_monospace() {
    let font = FontInfo {
        base_font: "Courier".to_string(),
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

    assert_eq!(font.get_glyph_width(65), 600.0);
    assert_eq!(font.get_glyph_width(105), 600.0);
    assert_eq!(font.get_glyph_width(32), 600.0);
}

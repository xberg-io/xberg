use super::*;

#[test]
fn cipher_discriminator_flags_disagreeing_builtin_encoding() {
    // A subset cipher: ASCII-letter codes resolve to unrelated glyphs, so
    // they disagree with WinAnsi on every overlapping code (0/N agree). ~keep
    let cipher: HashMap<u8, char> = [(b'A', 'ñ'), (b'B', 'k'), (b'C', 'º'), (b'D', 'p')]
        .into_iter()
        .collect();
    assert!(builtin_encoding_looks_like_cipher(&cipher, "WinAnsiEncoding"));
}

#[test]
fn cipher_discriminator_keeps_mostly_agreeing_builtin_encoding() {
    // A real text encoding: agrees with the named base on most codes (a
    // single non-standard slot is not enough to look like a cipher). ~keep
    let real: HashMap<u8, char> = [(b'A', 'A'), (b'B', 'B'), (b'C', 'C'), (0xCA, ' ')]
        .into_iter()
        .collect();
    assert!(!builtin_encoding_looks_like_cipher(&real, "WinAnsiEncoding"));
}

#[test]
fn cipher_discriminator_no_overlap_is_not_a_cipher() {
    // No codes overlap the named base's mapped range → no evidence → not a
    // cipher (preserve the prior overlay behaviour). ~keep
    let empty: HashMap<u8, char> = HashMap::new();
    assert!(!builtin_encoding_looks_like_cipher(&empty, "WinAnsiEncoding"));
}

#[test]
fn test_standard_encoding_ascii() {
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", b'A'), Some("A".to_string()));
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", b'Z'), Some("Z".to_string()));
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", b'0'), Some("0".to_string()));
}

#[test]
fn test_standard_encoding_space() {
    assert_eq!(standard_encoding_lookup("WinAnsiEncoding", b' '), Some(" ".to_string()));
}

#[test]
fn test_font_info_is_bold() {
    let font = FontInfo {
        base_font: "Times-Bold".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: Some(700),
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
    assert!(font.is_bold());

    let font2 = FontInfo {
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
    assert!(!font2.is_bold());
}

#[test]
fn test_font_info_is_italic() {
    let font = FontInfo {
        base_font: "Times-Italic".to_string(),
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
    assert!(font.is_italic());

    let font2 = FontInfo {
        base_font: "Courier-Oblique".to_string(),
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
    assert!(font2.is_italic());
}

#[test]
fn test_char_to_unicode_with_tounicode() {
    let cmap_data = b"beginbfchar\n<0041> <0058>\nendbfchar";

    let font = FontInfo {
        base_font: "CustomFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: Some(LazyCMap::new(cmap_data.to_vec())),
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

    assert_eq!(font.char_to_unicode(0x41), Some("X".to_string()));
    assert_eq!(font.char_to_unicode(0x42), Some("B".to_string()));
}

#[test]
fn font_dictionary_warnings_exclude_untrusted_names_and_objects() {
    const SECRET_FONT: &str = "CONFIDENTIAL_FONT_73da";
    const SECRET_OBJECT: &str = "CONFIDENTIAL_DIFFERENCE_916c";
    let doc = minimal_pdf_doc();
    let type3 = Object::Dictionary(HashMap::from([
        ("Subtype".to_string(), Object::Name("Type3".to_string())),
        ("BaseFont".to_string(), Object::Name(SECRET_FONT.to_string())),
    ]));
    let encoding = Object::Dictionary(HashMap::from([(
        "Differences".to_string(),
        Object::Array(vec![Object::String(SECRET_OBJECT.as_bytes().to_vec())]),
    )]));

    let logs = capture_warnings(|| {
        FontInfo::from_dict(&type3, &doc).expect("minimal Type3 dictionary must parse");
        FontInfo::parse_encoding(&encoding, &doc, None, false).expect("malformed differences must recover");
    });

    assert_eq!(logs.len(), 2, "expected exactly two recovery warnings: {logs:#?}");
    assert_eq!(
        logs.iter()
            .filter(|event| {
                event.contains("operation=\"load_font\"") && event.contains("error_code=\"type3_font\"")
            })
            .count(),
        1
    );
    assert_eq!(
        logs.iter()
            .filter(|event| {
                event.contains("operation=\"parse_font_encoding\"")
                    && event.contains("error_code=\"invalid_differences_entry\"")
            })
            .count(),
        1
    );
    let rendered = format!("{logs:?}");
    assert!(!rendered.contains(SECRET_FONT));
    assert!(!rendered.contains(SECRET_OBJECT));
}

#[test]
fn cid_font_recovery_warnings_cover_all_malformed_branches_without_names() {
    const SECRET_FONT: &str = "CONFIDENTIAL_CID_FONT_01c8";
    const SECRET_OBJECT: &str = "CONFIDENTIAL_CID_OBJECT_79e3";
    let doc = minimal_pdf_doc();
    let system_info = Object::Dictionary(HashMap::from([
        ("Registry".to_string(), Object::String(b"Adobe".to_vec())),
        ("Ordering".to_string(), Object::String(b"Identity".to_vec())),
        ("Supplement".to_string(), Object::Integer(0)),
    ]));
    let cid_font = Object::Dictionary(HashMap::from([
        ("Subtype".to_string(), Object::Name("CIDFontType2".to_string())),
        ("CIDSystemInfo".to_string(), system_info),
        (
            "CIDToGIDMap".to_string(),
            Object::String(SECRET_OBJECT.as_bytes().to_vec()),
        ),
    ]));
    let descendants = HashMap::from([(
        "DescendantFonts".to_string(),
        Object::Array(vec![cid_font, Object::Null]),
    )]);

    let logs = capture_warnings(|| {
        FontInfo::parse_descendant_fonts(&descendants, SECRET_FONT, &doc).unwrap();
        for w2 in [
            vec![Object::Name(SECRET_OBJECT.to_string())],
            vec![
                Object::Integer(65_535),
                Object::Array(vec![
                    Object::Integer(1),
                    Object::Integer(2),
                    Object::Integer(3),
                    Object::Integer(4),
                    Object::Integer(5),
                    Object::Integer(6),
                ]),
            ],
            vec![
                Object::Integer(1),
                Object::Array(vec![
                    Object::Name(SECRET_OBJECT.to_string()),
                    Object::Integer(2),
                    Object::Integer(3),
                ]),
            ],
            vec![Object::Integer(1), Object::Integer(2), Object::Integer(3)],
            vec![Object::Integer(1), Object::Name(SECRET_OBJECT.to_string())],
        ] {
            FontInfo::parse_cid_vertical_metrics(&HashMap::from([("W2".to_string(), Object::Array(w2))]), SECRET_FONT);
        }
        for widths in [
            vec![Object::Name(SECRET_OBJECT.to_string())],
            vec![Object::Integer(1), Object::Integer(2)],
            vec![
                Object::Integer(1),
                Object::Integer(2),
                Object::Name(SECRET_OBJECT.to_string()),
            ],
            vec![Object::Integer(1), Object::Name(SECRET_OBJECT.to_string())],
        ] {
            FontInfo::parse_cid_widths(&HashMap::from([("W".to_string(), Object::Array(widths))]), SECRET_FONT);
        }
    });

    assert_eq!(logs.len(), 12, "expected every malformed CID branch once: {logs:#?}");
    for (operation, error_code) in [
        ("parse_descendant_fonts", "extra_descendants"),
        ("parse_descendant_fonts", "inline_descendant"),
        ("parse_cid_to_gid_map", "invalid_map_type"),
        ("parse_cid_vertical_metrics", "invalid_start_cid"),
        ("parse_cid_vertical_metrics", "cid_out_of_range"),
        ("parse_cid_vertical_metrics", "invalid_metric_triple"),
        ("parse_cid_vertical_metrics", "truncated_range"),
        ("parse_cid_vertical_metrics", "invalid_range_type"),
        ("parse_cid_widths", "invalid_start_cid"),
        ("parse_cid_widths", "missing_range_width"),
        ("parse_cid_widths", "invalid_range_width"),
        ("parse_cid_widths", "invalid_range_type"),
    ] {
        assert_eq!(
            logs.iter()
                .filter(|event| {
                    event.contains(&format!("operation=\"{operation}\""))
                        && event.contains(&format!("error_code=\"{error_code}\""))
                })
                .count(),
            1,
            "missing exact {operation}/{error_code} event: {logs:#?}"
        );
    }
    let rendered = format!("{logs:?}");
    assert!(!rendered.contains(SECRET_FONT));
    assert!(!rendered.contains(SECRET_OBJECT));
}

/// A font whose /ToUnicode CMap fails to parse must WARN about the
/// fallback exactly once, no matter how many distinct character codes
/// are decoded — this branch has no `OnceLock` of its own, so the
/// guard reuses `type0_unicode_memo` (see the `~keep` comment on the
/// `else` arm in `char_to_unicode_uncached`) instead of re-parsing per
/// glyph and spamming one WARN per code.
#[test]
fn unparseable_tounicode_cmap_warns_once_across_many_character_codes() {
    let garbage_cmap = b"RANDOM BINARY GARBAGE, NOT A CMAP STREAM AT ALL 0xDEADBEEF".to_vec();

    let font = FontInfo {
        base_font: "BrokenCMapFont".to_string(),
        subtype: "Type0".to_string(),
        encoding: Encoding::Identity,
        to_unicode: Some(LazyCMap::new_for_font(garbage_cmap, "BrokenCMapFont".to_string())),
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
        cid_font_type: Some("CIDFontType2".to_string()),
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

    let logs = capture_warnings(|| {
        for char_code in 0u32..50 {
            let _ = font.char_to_unicode(char_code);
        }
    });

    let failure_warnings = logs
        .iter()
        .filter(|message| message.contains("PDF operation degraded"))
        .count();
    assert_eq!(
        failure_warnings, 1,
        "a broken ToUnicode must WARN once per font, not once per character \
             code and not twice for one failure; got: {logs:?}"
    );
}

#[test]
fn test_char_to_unicode_standard_encoding() {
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

    assert_eq!(font.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font.char_to_unicode(0x20), Some(" ".to_string()));
}

#[test]
fn test_char_to_unicode_identity() {
    let font_type0 = FontInfo {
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

    assert_eq!(font_type0.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font_type0.char_to_unicode(0x263A), Some("\u{263A}".to_string()));

    let font_type1 = FontInfo {
        base_font: "TimesRoman".to_string(),
        subtype: "Type1".to_string(),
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

    assert_eq!(font_type1.char_to_unicode(0x41), Some("A".to_string()));
    assert_eq!(font_type1.char_to_unicode(0x263A), Some("☺".to_string()));
}

#[test]
fn test_lookup_predefined_cmap_adobe_gb1() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "GB1".to_string(),
        supplement: 2,
    });

    assert_eq!(lookup_predefined_cmap("UniGB-UCS2-H", &cid_system_info, 34), Some(0x41));

    assert_eq!(
        lookup_predefined_cmap("UniGB-UCS2-H", &cid_system_info, 4559),
        Some(0x4E2D)
    );

    assert_eq!(lookup_predefined_cmap("UniGB-UCS2-H", &cid_system_info, 50000), None);

    assert_eq!(lookup_predefined_cmap("UniGB-UCS2-H", &None, 34), None);
}

#[test]
fn test_lookup_predefined_cmap_adobe_japan1() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Japan1".to_string(),
        supplement: 4,
    });

    assert_eq!(
        lookup_predefined_cmap("UniJIS-UCS2-H", &cid_system_info, 34),
        Some(0x41)
    );

    assert_eq!(
        lookup_predefined_cmap("UniJIS-UCS2-H", &cid_system_info, 843),
        Some(0x3042)
    );

    assert_eq!(lookup_predefined_cmap("UniJIS-UCS2-H", &cid_system_info, 50000), None);
}

#[test]
fn test_lookup_predefined_cmap_adobe_cns1() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "CNS1".to_string(),
        supplement: 3,
    });

    assert_eq!(
        lookup_predefined_cmap("UniCNS-UCS2-H", &cid_system_info, 34),
        Some(0x41)
    );

    assert_eq!(
        lookup_predefined_cmap("UniCNS-UCS2-H", &cid_system_info, 595),
        Some(0x4E00)
    );
}

#[test]
fn test_lookup_predefined_cmap_adobe_korea1() {
    let cid_system_info = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "Korea1".to_string(),
        supplement: 1,
    });

    assert_eq!(lookup_predefined_cmap("UniKS-UCS2-H", &cid_system_info, 34), Some(0x41));

    assert_eq!(
        lookup_predefined_cmap("UniKS-UCS2-H", &cid_system_info, 1086),
        Some(0xAC00)
    );
}

#[test]
fn test_lookup_predefined_cmap_wrong_ordering() {
    let cid_system_info_wrong = Some(CIDSystemInfo {
        registry: "Adobe".to_string(),
        ordering: "WrongOrdering".to_string(),
        supplement: 1,
    });

    assert_eq!(lookup_predefined_cmap("UniGB-UCS2-H", &cid_system_info_wrong, 34), None);
}

#[test]
fn test_encoding_clone() {
    let enc = Encoding::Standard("WinAnsiEncoding".to_string());
    let enc2 = enc.clone();
    match enc2 {
        Encoding::Standard(name) => assert_eq!(name, "WinAnsiEncoding"),
        _ => panic!("Wrong encoding type"),
    }
}

#[test]
fn test_font_info_clone() {
    let font = FontInfo {
        base_font: "Test".to_string(),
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

    let font2 = font.clone();
    assert_eq!(font2.base_font, "Test");
}

#[test]
fn test_glyph_name_to_unicode_basic() {
    assert_eq!(glyph_name_to_unicode("A"), Some('A'));
    assert_eq!(glyph_name_to_unicode("a"), Some('a'));
    assert_eq!(glyph_name_to_unicode("zero"), Some('0'));
    assert_eq!(glyph_name_to_unicode("nine"), Some('9'));
}

#[test]
fn test_glyph_name_to_unicode_punctuation() {
    assert_eq!(glyph_name_to_unicode("space"), Some(' '));
    assert_eq!(glyph_name_to_unicode("quotesingle"), Some('\''));
    assert_eq!(glyph_name_to_unicode("grave"), Some('`'));
    assert_eq!(glyph_name_to_unicode("hyphen"), Some('-'));
    // Official AGL: "minus" maps to U+2212 (MINUS SIGN), not U+002D (HYPHEN-MINUS) ~keep
    assert_eq!(glyph_name_to_unicode("minus"), Some('−'));
}

#[test]
fn test_glyph_name_to_unicode_special() {
    assert_eq!(glyph_name_to_unicode("bullet"), Some('•'));
    assert_eq!(glyph_name_to_unicode("dagger"), Some('†'));
    assert_eq!(glyph_name_to_unicode("daggerdbl"), Some('‡'));
    assert_eq!(glyph_name_to_unicode("ellipsis"), Some('…'));
    assert_eq!(glyph_name_to_unicode("emdash"), Some('—'));
    assert_eq!(glyph_name_to_unicode("endash"), Some('–'));
}

#[test]
fn test_glyph_name_to_unicode_quotes() {
    assert_eq!(glyph_name_to_unicode("quotesinglbase"), Some('‚'));
    assert_eq!(glyph_name_to_unicode("quotedblbase"), Some('„'));
    // Official AGL uses proper curly quotes, not straight quotes ~keep
    assert_eq!(glyph_name_to_unicode("quotedblleft"), Some('\u{201C}'));
    assert_eq!(glyph_name_to_unicode("quotedblright"), Some('\u{201D}'));
    assert_eq!(glyph_name_to_unicode("quoteleft"), Some('\u{2018}'));
    assert_eq!(glyph_name_to_unicode("quoteright"), Some('\u{2019}'));
}

#[test]
fn test_glyph_name_to_unicode_accented() {
    assert_eq!(glyph_name_to_unicode("Aacute"), Some('Á'));
    assert_eq!(glyph_name_to_unicode("aacute"), Some('á'));
    assert_eq!(glyph_name_to_unicode("Ntilde"), Some('Ñ'));
    assert_eq!(glyph_name_to_unicode("ntilde"), Some('ñ'));
}

#[test]
fn test_glyph_name_to_unicode_currency() {
    assert_eq!(glyph_name_to_unicode("Euro"), Some('€'));
    assert_eq!(glyph_name_to_unicode("sterling"), Some('£'));
    assert_eq!(glyph_name_to_unicode("yen"), Some('¥'));
    assert_eq!(glyph_name_to_unicode("cent"), Some('¢'));
}

#[test]
fn test_glyph_name_to_unicode_ligatures() {
    assert_eq!(glyph_name_to_unicode("fi"), Some('ﬁ'));
    assert_eq!(glyph_name_to_unicode("fl"), Some('ﬂ'));
    assert_eq!(glyph_name_to_unicode("ffi"), Some('ﬃ'));
}

#[test]
fn test_glyph_name_to_unicode_uni_xxxx() {
    assert_eq!(glyph_name_to_unicode("uni0041"), Some('A'));
    assert_eq!(glyph_name_to_unicode("uni2022"), Some('•'));
}

#[test]
fn test_glyph_name_to_unicode_u_xxxx() {
    assert_eq!(glyph_name_to_unicode("u0041"), Some('A'));
    assert_eq!(glyph_name_to_unicode("u2022"), Some('•'));
}

#[test]
fn test_glyph_name_to_unicode_unknown() {
    assert_eq!(glyph_name_to_unicode("unknownglyph"), None);
    assert_eq!(glyph_name_to_unicode(""), None);
}

#[test]
fn test_char_to_unicode_custom_encoding() {
    let mut custom_map = HashMap::new();
    custom_map.insert(0x41, 'X');
    custom_map.insert(0x42, '•');

    let font = FontInfo {
        base_font: "CustomFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Custom(custom_map),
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

    assert_eq!(font.char_to_unicode(0x41), Some("X".to_string()));
    assert_eq!(font.char_to_unicode(0x42), Some("•".to_string()));
    assert_eq!(font.char_to_unicode(0x43), None);
}

/// Integration Test 1: ForceBold flag detection (PDF Spec Table 123, bit 19)
#[test]
fn test_get_font_weight_force_bold_flag() {
    let font_with_force_bold = FontInfo {
        base_font: "Helvetica".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: Some(0x40000),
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

    assert_eq!(font_with_force_bold.get_font_weight(), FontWeight::Bold);
    assert!(font_with_force_bold.is_bold());

    let font_without_force_bold = FontInfo {
        base_font: "Helvetica".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: Some(0x80000),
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

    assert_eq!(font_without_force_bold.get_font_weight(), FontWeight::Normal);
    assert!(!font_without_force_bold.is_bold());
}

/// Integration Test 2: StemV analysis for weight inference
#[test]
fn test_get_font_weight_stem_v_analysis() {
    let font_heavy_stem = FontInfo {
        base_font: "UnknownFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: Some(120.0),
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

    assert_eq!(font_heavy_stem.get_font_weight(), FontWeight::Bold);
    assert!(font_heavy_stem.is_bold());

    let font_medium_stem = FontInfo {
        base_font: "UnknownFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: Some(95.0),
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

    assert_eq!(font_medium_stem.get_font_weight(), FontWeight::Medium);
    assert!(!font_medium_stem.is_bold());

    let font_light_stem = FontInfo {
        base_font: "UnknownFont".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: Some(70.0),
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

    assert_eq!(font_light_stem.get_font_weight(), FontWeight::Normal);
    assert!(!font_light_stem.is_bold());
}

/// Integration Test 3: Priority cascade (FontWeight > ForceBold > Name > StemV)
#[test]
fn test_get_font_weight_priority_cascade() {
    let font_explicit = FontInfo {
        base_font: "Helvetica-Bold".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: Some(300),
        flags: Some(0x40000),
        stem_v: Some(120.0),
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

    assert_eq!(font_explicit.get_font_weight(), FontWeight::Light);
    assert!(!font_explicit.is_bold());

    let font_force_bold = FontInfo {
        base_font: "Helvetica".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: Some(0x40000),
        stem_v: Some(70.0),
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

    assert_eq!(font_force_bold.get_font_weight(), FontWeight::Bold);
    assert!(font_force_bold.is_bold());

    let font_name = FontInfo {
        base_font: "Helvetica-Bold".to_string(),
        subtype: "Type1".to_string(),
        encoding: Encoding::Standard("WinAnsiEncoding".to_string()),
        to_unicode: None,
        font_weight: None,
        flags: None,
        stem_v: Some(70.0),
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

    assert_eq!(font_name.get_font_weight(), FontWeight::Bold);
    assert!(font_name.is_bold());
}

/// Integration Test 4: Name heuristics for all weight categories
#[test]
fn test_get_font_weight_name_heuristics() {
    let font_black = FontInfo {
        base_font: "Helvetica-Black".to_string(),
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
    assert_eq!(font_black.get_font_weight(), FontWeight::Black);
    assert!(font_black.is_bold());

    let font_extrabold = FontInfo {
        base_font: "Arial-ExtraBold".to_string(),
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
    assert_eq!(font_extrabold.get_font_weight(), FontWeight::ExtraBold);
    assert!(font_extrabold.is_bold());

    let font_bold = FontInfo {
        base_font: "TimesNewRoman-Bold".to_string(),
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
    assert_eq!(font_bold.get_font_weight(), FontWeight::Bold);
    assert!(font_bold.is_bold());

    let font_semibold = FontInfo {
        base_font: "Arial-SemiBold".to_string(),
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
    assert_eq!(font_semibold.get_font_weight(), FontWeight::SemiBold);
    assert!(font_semibold.is_bold());

    let font_medium = FontInfo {
        base_font: "Roboto-Medium".to_string(),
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
    assert_eq!(font_medium.get_font_weight(), FontWeight::Medium);
    assert!(!font_medium.is_bold());

    let font_light = FontInfo {
        base_font: "Helvetica-Light".to_string(),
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
    assert_eq!(font_light.get_font_weight(), FontWeight::Light);
    assert!(!font_light.is_bold());

    let font_extralight = FontInfo {
        base_font: "Roboto-ExtraLight".to_string(),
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
    assert_eq!(font_extralight.get_font_weight(), FontWeight::ExtraLight);
    assert!(!font_extralight.is_bold());

    let font_thin = FontInfo {
        base_font: "HelveticaNeue-Thin".to_string(),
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
    assert_eq!(font_thin.get_font_weight(), FontWeight::Thin);
    assert!(!font_thin.is_bold());

    let font_normal = FontInfo {
        base_font: "Helvetica".to_string(),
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
    assert_eq!(font_normal.get_font_weight(), FontWeight::Normal);
    assert!(!font_normal.is_bold());
}

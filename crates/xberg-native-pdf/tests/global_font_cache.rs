//! The process-wide font cache API, in a binary of its own: any other test that loads a font writes to the same
//! cache, so "clear leaves it empty" only holds in an otherwise idle process. Keep this the only test here. ~keep

use std::collections::HashMap;
use std::sync::Arc;

use xberg_native_pdf::fonts::global_cache::{
    clear_global_font_cache, global_font_cache_get, global_font_cache_insert, global_font_cache_stats,
    set_global_font_cache_capacity,
};
use xberg_native_pdf::fonts::{Encoding, FontInfo, VerticalMetrics};

/// Create a minimal FontInfo for testing.
fn make_test_font(name: &str) -> FontInfo {
    FontInfo {
        base_font: name.to_string(),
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
        default_width: 600.0,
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
    }
}

#[test]
fn test_global_api_insert_get_clear_stats() {
    let key_base = 9_000_000u128;
    let (_, default_capacity) = global_font_cache_stats();

    let font = Arc::new(make_test_font("GlobalTestFont"));
    global_font_cache_insert(key_base, Arc::clone(&font));

    let cached = global_font_cache_get(key_base);
    assert!(cached.is_some());
    assert_eq!(cached.unwrap().base_font, "GlobalTestFont");

    assert!(global_font_cache_get(key_base + 999).is_none());

    let (size, cap) = global_font_cache_stats();
    assert!(size >= 1);
    assert!(cap > 0);

    clear_global_font_cache();
    assert!(global_font_cache_get(key_base).is_none());

    let (size_after, _) = global_font_cache_stats();
    assert_eq!(size_after, 0);

    set_global_font_cache_capacity(default_capacity);
}

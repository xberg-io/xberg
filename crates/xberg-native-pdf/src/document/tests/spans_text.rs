use super::super::*;
use super::common::*;

#[test]
fn test_push_line_breaks_table_row_single_newline() {
    // A table-row boundary (single_break = true) emits exactly one newline
    // regardless of the geometric row pitch. ~keep
    let prev = make_test_span("North", 72.0, 700.0, 30.0, 12.0);
    let span = make_test_span("South", 72.0, 676.0, 30.0, 12.0); // 24pt gap ≈ 1.7em ~keep
    let mut out = String::new();
    PdfDocument::push_line_breaks(&mut out, &prev, &span, 24.0, true);
    assert_eq!(out, "\n", "table row boundary must be a single newline");
    // The same gap WITHOUT the table flag rounds to a blank line (2). ~keep
    let mut out2 = String::new();
    PdfDocument::push_line_breaks(&mut out2, &prev, &span, 24.0, false);
    assert_eq!(out2, "\n\n", "non-table ~1.7em gap keeps the geometric blank line");
    // A single-line gap stays one newline either way. ~keep
    let mut out3 = String::new();
    PdfDocument::push_line_breaks(&mut out3, &prev, &span, 14.0, false);
    assert_eq!(out3, "\n");
}

#[test]
fn test_should_insert_space_same_line_with_gap() {
    let prev = make_test_span("Hello", 0.0, 100.0, 50.0, 12.0);
    let current = make_test_span("World", 56.0, 100.0, 50.0, 12.0);
    // 6pt gap (> 0.25 * 12 = 3pt) ~keep
    assert!(PdfDocument::should_insert_space(&prev, &current));
}

/// A single word drawn as two same-font runs with real (varying) per-glyph
/// metrics that overlap by a fraction of a point ("PLANAL"+"TINA", the
/// planaltina kerning-split repro) is a reliable kerning overlap: the
/// assembler must NOT insert a space, reconstructing "PLANALTINA".
#[test]
fn test_reliable_kerning_overlap_recognizes_split_word() {
    let mut prev = make_test_span("PLANAL", 100.0, 700.0, 38.35, 10.0);
    prev.char_widths = vec![6.67, 5.56, 6.67, 7.22, 6.67, 5.56]; // real Helvetica ~keep
    let span = make_test_span("TINA", 136.64, 700.0, 22.78, 10.0);
    let gap = span.bbox.x - (prev.bbox.x + prev.bbox.width); // ≈ -1.71pt overlap ~keep
    assert!(
        PdfDocument::is_reliable_kerning_overlap(&prev, &span, gap),
        "varying-width same-font runs overlapping by <1em must read as one word"
    );
}

/// A font with no /Widths array falls back to a uniform advance per glyph,
/// over-reporting each width and manufacturing a fake overlap between two
/// SEPARATE words ("STATION"+"FREEDOM"). Uniform char_widths must NOT be
/// treated as a kerning overlap — the assembler keeps the word-boundary
/// space.
#[test]
fn test_reliable_kerning_overlap_rejects_uniform_fallback_widths() {
    let mut prev = make_test_span("STATION", 100.0, 700.0, 42.0, 10.0);
    prev.char_widths = vec![6.0; 7]; // uniform missing-/Widths fallback ~keep
    let span = make_test_span("FREEDOM", 141.0, 700.0, 42.0, 10.0);
    let gap = span.bbox.x - (prev.bbox.x + prev.bbox.width); // -1.0pt fake overlap ~keep
    assert!(
        !PdfDocument::is_reliable_kerning_overlap(&prev, &span, gap),
        "uniform fallback widths are an inflated-width artifact, not kerning"
    );
}

/// A coarse width table with only two distinct advances (e.g. a font that
/// reports one width for wide glyphs and one for narrow) is not genuine
/// proportional metrics — it manufactures fake overlaps between SEPARATE
/// words ("território"+"e"). Two distinct advances must NOT qualify.
#[test]
fn test_reliable_kerning_overlap_rejects_coarse_two_value_widths() {
    let mut prev = make_test_span("território", 32.0, 700.0, 68.0, 13.6);
    prev.char_widths = vec![6.8, 6.8, 6.8, 6.8, 6.8, 6.8, 3.4, 3.4, 6.8, 6.8];
    let span = make_test_span("e", 66.0, 700.0, 6.8, 13.6);
    let gap = span.bbox.x - (prev.bbox.x + prev.bbox.width);
    assert!(!PdfDocument::is_reliable_kerning_overlap(&prev, &span, gap));
}

/// A lowercase→uppercase transition at an overlapping join is a
/// word/sentence boundary ("...with"+"Gp53"), not one word split by
/// kerning — it must NOT be treated as a reliable kerning overlap even with
/// real varying widths.
#[test]
fn test_reliable_kerning_overlap_rejects_lowercase_to_uppercase_boundary() {
    let mut prev = make_test_span("with", 100.0, 700.0, 20.0, 12.0);
    prev.char_widths = vec![6.7, 3.3, 4.8, 6.7];
    let span = make_test_span("Gp53", 118.0, 700.0, 24.0, 12.0);
    let gap = span.bbox.x - (prev.bbox.x + prev.bbox.width); // -2pt overlap ~keep
    assert!(!PdfDocument::is_reliable_kerning_overlap(&prev, &span, gap));
}

#[test]
fn merge_sub_superscript_accepts_fstatistic() {
    let mut spans = vec![
        make_test_span("F", 0.0, 100.0, 8.0, 12.0),
        make_test_span("4,176", 8.0, 98.0, 12.0, 8.0),
    ];
    PdfDocument::merge_sub_superscript_spans(&mut spans);
    assert_eq!(spans.len(), 1, "index cluster must merge into base");
    assert_eq!(spans[0].text, "F4,176");
}

#[test]
fn merge_sub_superscript_accepts_text_rise_flagged() {
    let mut base = make_test_span("M", 0.0, 100.0, 10.0, 12.0);
    base.text_rise = 0.0;
    let mut sup = make_test_span("\u{22C6}", 10.5, 103.0, 6.0, 12.0);
    sup.text_rise = 0.30;
    let mut spans = vec![base, sup];
    PdfDocument::merge_sub_superscript_spans(&mut spans);
    assert_eq!(spans.len(), 1, "Ts-flagged superscript must merge into base");
    assert_eq!(spans[0].text, "M\u{22C6}");
}

#[test]
fn merge_sub_superscript_accepts_same_baseline_numeric() {
    let base = make_test_span("[", 0.0, 100.0, 6.0, 18.0);
    let sup = make_test_span("123", 6.0, 100.0, 20.0, 13.0);
    let mut spans = vec![base, sup];
    PdfDocument::merge_sub_superscript_spans(&mut spans);
    assert_eq!(spans.len(), 1, "same-baseline numeric superscript must merge");
    assert_eq!(spans[0].text, "[123");
}

#[test]
fn merge_sub_superscript_rejects_same_baseline_alpha() {
    let base = make_test_span("A", 0.0, 100.0, 12.0, 18.0);
    let sub = make_test_span("bc", 12.0, 100.0, 8.0, 13.0);
    let mut spans = vec![base, sub];
    PdfDocument::merge_sub_superscript_spans(&mut spans);
    assert_eq!(spans.len(), 2, "same-baseline alpha run must not merge");
}

#[test]
fn merge_sub_superscript_keeps_table_number_separate() {
    // Guard: a bare figure/table number after a WORD base is not an index
    // cluster (no comma) and the word base is invalid — stays separate. ~keep
    let mut spans = vec![
        make_test_span("Table", 0.0, 100.0, 30.0, 12.0),
        make_test_span("3", 31.0, 100.0, 6.0, 12.0),
    ];
    PdfDocument::merge_sub_superscript_spans(&mut spans);
    assert_eq!(spans.len(), 2, "Table 3 must not merge");
}

#[test]
fn merge_sub_superscript_keeps_numeric_base_and_marker_separate() {
    let mut spans = vec![
        make_test_span("3", 250.14, 317.57, 6.48, 12.96),
        make_test_span("5", 256.73, 317.57, 4.26, 8.52),
    ];
    PdfDocument::merge_sub_superscript_spans(&mut spans);
    assert_eq!(spans.len(), 2, "a smaller marker must not turn 3 into 35");
}

#[test]
fn small_numeric_span_after_numeric_prose_gets_a_separator() {
    // Circular 6/2025, p. 5: the smaller footnote marker 5 abuts "comma 3".
    // Both extracted spans have the same bbox bottom and only a 0.11pt gap.
    let body = make_test_span("Il successivo comma 3", 121.1, 317.57, 135.52274, 12.96);
    let marker = make_test_span("5", 256.73, 317.57, 4.26, 8.52);
    assert!(PdfDocument::should_insert_space(&body, &marker));

    let ordinary_digit = make_test_span("5", 256.73, 317.57, 4.26, 12.96);
    assert!(!PdfDocument::should_insert_space(&body, &ordinary_digit));
}

#[test]
fn test_should_insert_space_same_line_no_gap() {
    let prev = make_test_span("Hello", 0.0, 100.0, 50.0, 12.0);
    let current = make_test_span("World", 51.0, 100.0, 50.0, 12.0);
    // 1pt gap (< 0.25 * 12 = 3pt) ~keep
    assert!(!PdfDocument::should_insert_space(&prev, &current));
}

#[test]
fn test_should_insert_space_different_lines() {
    let prev = make_test_span("Hello", 0.0, 100.0, 50.0, 12.0);
    let current = make_test_span("World", 56.0, 120.0, 50.0, 12.0);
    // Different lines = false (no space needed, line break instead) ~keep
    assert!(!PdfDocument::should_insert_space(&prev, &current));
}

#[test]
fn test_should_insert_space_column_gap() {
    let prev = make_test_span("Hello", 0.0, 100.0, 50.0, 12.0);
    let current = make_test_span("World", 200.0, 100.0, 50.0, 12.0);
    // Issue 487 (pr-138-example.pdf rate tables): a very large
    // same-line gap (here 150 pt > 5 em) must still produce a single
    // space. The earlier `gap < font_size * 5.0` upper bound made
    // this return false, after which the caller concatenated the two
    // spans without a separator and `3.80%` + `4.41%` came out as
    // `3.80%4.41%`. Large gap = different column = still a space. ~keep
    assert!(PdfDocument::should_insert_space(&prev, &current));
}

/// Stacked two-line column/table-header cell: `Comparison` drawn over
/// `rate` at a baseline drop that stays just under `same_line_threshold`,
/// so the caller treats them as one line and defers here. The two spans
/// horizontally OVERLAP (negative gap), which the positive-gap test would
/// reject — fusing them into `Comparisonrate`. A negative gap combined with
/// a real baseline shift is two stacked tokens (never intra-word kerning,
/// which shares a baseline), so a space must be inserted.
#[test]
fn test_stacked_cell_needs_space_overlapping_rows() {
    // fs=12 → same_line_threshold = max(14.4, 3.6) = 14.4; y_diff = 8 stays
    // under it (one line), gap = 20 - 60 = -40 (overlap). ~keep
    let upper = make_test_span("Comparison", 0.0, 108.0, 60.0, 12.0);
    let lower = make_test_span("rate", 20.0, 100.0, 25.0, 12.0);
    assert!(
        PdfDocument::stacked_cell_needs_space(&upper, &lower),
        "stacked overlapping cells with a baseline shift must be separated by a space"
    );
}

/// Guard: two spans on the SAME baseline that overlap by a couple points
/// (real intra-word kerning, e.g. `eigen`+`value` split by a font's tight
/// side-bearings) must NOT be flagged — the baseline shift is what
/// distinguishes a stacked cell from kerning.
#[test]
fn test_stacked_cell_same_baseline_overlap_is_kerning() {
    let prev = make_test_span("eigen", 0.0, 100.0, 30.0, 12.0);
    let current = make_test_span("value", 28.0, 100.0, 30.0, 12.0);
    assert!(
        !PdfDocument::stacked_cell_needs_space(&prev, &current),
        "same-baseline overlap is intra-word kerning, not a word boundary"
    );
}

/// Two glyphs of the same complex Brahmic script with an intra-word
/// gap (a Bengali matra-cluster `ছো` followed by `ট`, ~9pt apart at 13pt)
/// must NOT get a heuristic space — word breaks in these scripts are
/// carried by explicit SPACE glyphs (§14.8.2.5), and the Latin-tuned gap
/// test otherwise splits syllables (`ছো ট`). Mirrors the CJK guard.
#[test]
fn test_should_insert_space_suppressed_within_complex_script() {
    // Bengali: prev ends in matra ো (U+09CB), next is consonant ট (U+09AF…
    // here U+099F) — same script, ~9pt gap. ~keep
    let prev = make_test_span("\u{099B}\u{09CB}", 0.0, 100.0, 7.0, 13.0);
    let current = make_test_span("\u{099F}", 16.0, 100.0, 5.0, 13.0);
    assert!(
        !PdfDocument::should_insert_space(&prev, &current),
        "intra-word complex-script gap must not insert a space"
    );
    // Tamil likewise (prev ends in vowel sign ை U+0BC8, next consonant). ~keep
    let p2 = make_test_span("\u{0B87}\u{0BA9}\u{0BC8}", 0.0, 100.0, 20.0, 13.0);
    let c2 = make_test_span("\u{0B9A}\u{0BCD}", 30.0, 100.0, 8.0, 13.0);
    assert!(!PdfDocument::should_insert_space(&p2, &c2));
}

/// The guard is script-specific: a complex-script glyph meeting a Latin
/// glyph across a real gap still gets its boundary space (only *same*-script
/// intra-word gaps are suppressed).
#[test]
fn test_should_insert_space_kept_across_script_boundary() {
    let prev = make_test_span("\u{0B95}", 0.0, 100.0, 12.0, 13.0);
    let current = make_test_span("A", 18.0, 100.0, 8.0, 13.0);
    assert!(
        PdfDocument::should_insert_space(&prev, &current),
        "complex↔Latin boundary gap must keep its space"
    );
}

#[test]
fn test_column_spanning_decimal_wide_bbox() {
    // "1.10": 4 chars, cw=[3.98], expected=15.92, gap=9.8 > fs(7.0) → split ~keep
    let span = make_decimal_span("1.10", vec![3.9811199], 25.72, 7.0);
    assert!(PdfDocument::is_column_spanning_decimal(&span));
}

#[test]
fn test_column_spanning_decimal_5char_span() {
    // "12.11": 5 chars, cw=[3.98,3.98], expected=19.91, gap=7.73 > fs(7.0) → split ~keep
    let span = make_decimal_span("12.11", vec![3.9811199, 3.9811199], 27.64, 7.0);
    assert!(PdfDocument::is_column_spanning_decimal(&span));
}

#[test]
fn test_column_spanning_decimal_normal_bbox() {
    // "1.5" with 3 entries matching 3 chars; bbox_w = expected → gap ≈ 0 → no split ~keep
    let span = make_decimal_span("1.5", vec![3.0, 3.0, 3.0], 9.0, 7.0);
    assert!(!PdfDocument::is_column_spanning_decimal(&span));
}

#[test]
fn test_column_spanning_decimal_non_digit() {
    // "hello.world" — letters, not digits → no split ~keep
    let span = make_decimal_span("hello.world", vec![], 60.0, 12.0);
    assert!(!PdfDocument::is_column_spanning_decimal(&span));
}

#[test]
fn test_column_spanning_decimal_multiple_dots() {
    // "1.2.3" — two dots → no split ~keep
    let span = make_decimal_span("1.2.3", vec![3.0], 25.0, 7.0);
    assert!(!PdfDocument::is_column_spanning_decimal(&span));
}

#[test]
fn test_push_span_text_splits_wide_decimal() {
    let span = make_decimal_span("1.10", vec![3.9811199], 25.72, 7.0);
    let mut out = String::new();
    PdfDocument::push_span_text(&mut out, &span);
    assert_eq!(out, "1 10");
}

#[test]
fn test_push_span_text_leaves_normal_decimal() {
    let span = make_decimal_span("3.14", vec![4.0, 4.0, 4.0, 4.0], 16.0, 12.0);
    let mut out = String::new();
    PdfDocument::push_span_text(&mut out, &span);
    assert_eq!(out, "3.14");
}

#[test]
fn test_soft_hyphen_inside_one_span_survives() {
    // A span is one run on one line, so a marker inside it sits at no line
    // break and was painted: Annex D note 5 makes WinAnsi 255 typographically
    // the same as hyphen. Only a seam between spans can be a wrap, judged by
    // `apply_soft_hyphen_seam` from the geometry. ~keep
    let span = make_decimal_span("recon\u{00AD}struction", vec![], 80.0, 12.0);
    let mut out = String::new();
    PdfDocument::push_span_text(&mut out, &span);
    assert_eq!(out, "recon\u{00AD}struction");
}

#[test]
fn several_soft_hyphens_inside_one_span_all_survive() {
    let span = make_decimal_span("un\u{00AD}be\u{00AD}liev\u{00AD}able", vec![], 100.0, 12.0);
    let mut out = String::new();
    PdfDocument::push_span_text(&mut out, &span);
    assert_eq!(out, "un\u{00AD}be\u{00AD}liev\u{00AD}able");
}

mod soft_hyphen_seam {
    use super::super::super::PdfDocument;
    use super::super::super::spans_text::SoftHyphenSeam;
    use crate::layout::TextSpan;

    fn seam_span(text: &str, x: f32, y: f32, width: f32, font_size: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: crate::geometry::Rect::new(x, y, width, font_size),
            font_name: "F1".into(),
            font_size,
            ..Default::default()
        }
    }

    #[test]
    fn test_backward_seam_keeps_the_marker_and_separates_the_runs() {
        let prev = seam_span("con\u{00AD}", 315.45, 639.61, 19.28, 9.9);
        let span = seam_span("and ", 294.82, 639.20, 17.70, 9.9);
        let mut text = String::from("ducted the\ncon\u{00AD}");

        let consumed = PdfDocument::apply_soft_hyphen_seam(&mut text, &prev, &span);

        assert!(!consumed, "the span must be left to the caller's cascade");
        assert!(
            text.ends_with("con\u{00AD} "),
            "the marker was dropped or the seam left empty: {text:?}"
        );
    }

    #[test]
    fn test_line_wrap_closes_and_consumes_the_span() {
        let prev = seam_span("admini\u{00AD}", 430.0, 700.0, 30.0, 10.0);
        let span = seam_span("stration", 72.0, 686.0, 38.0, 10.0);
        let mut text = String::from("the admini\u{00AD}");

        let consumed = PdfDocument::apply_soft_hyphen_seam(&mut text, &prev, &span);

        assert!(consumed, "a wrap writes the span itself");
        assert_eq!(text, "the administration");
    }

    #[test]
    fn test_wrap_geometry_across_rotations_is_not_a_seam() {
        let prev = seam_span("admini\u{00AD}", 430.0, 700.0, 30.0, 10.0);
        let mut span = seam_span("stration", 72.0, 686.0, 38.0, 10.0);
        span.rotation_degrees = 90.0;
        let mut text = String::from("the admini\u{00AD}");

        assert!(!PdfDocument::apply_soft_hyphen_seam(&mut text, &prev, &span));
        assert_eq!(text, "the admini\u{00AD}", "a run on another axis must not be joined");
    }

    #[test]
    fn contiguous_unpainted_runs_are_left_to_the_existing_rule() {
        let prev = seam_span("recon\u{00AD}", 72.0, 700.0, 28.0, 10.0);
        let span = seam_span("struction", 100.0, 700.0, 42.0, 10.0);
        let mut text = String::from("recon\u{00AD}");

        assert!(!PdfDocument::apply_soft_hyphen_seam(&mut text, &prev, &span));
        assert_eq!(
            text, "recon\u{00AD}",
            "an empty seam between contiguous glyphs stays empty"
        );
    }

    #[test]
    fn contiguous_painted_marker_is_kept_between_the_runs() {
        let mut prev = seam_span("Campus\u{00AD}", 72.0, 700.0, 40.0, 10.0);
        prev.char_widths = vec![5.0, 5.0, 5.0, 5.0, 5.0, 5.0, 4.0];
        let span = seam_span("Main", 112.0, 700.0, 20.0, 10.0);
        let mut text = String::from("Campus\u{00AD}");

        assert!(PdfDocument::apply_soft_hyphen_seam(&mut text, &prev, &span));
        assert_eq!(text, "Campus\u{00AD}Main");
    }

    #[test]
    fn test_marker_before_a_non_letter_is_not_a_seam() {
        let prev = seam_span("re\u{00AD}", 315.0, 640.0, 12.0, 9.9);
        let span = seam_span("42", 281.0, 639.4, 11.0, 9.9);
        let mut text = String::from("re\u{00AD}");

        assert!(!PdfDocument::apply_soft_hyphen_seam(&mut text, &prev, &span));
        assert_eq!(text, "re\u{00AD}");
    }

    #[test]
    fn test_classifier_separates_wraps_from_band_jitter() {
        let em = 10.0;
        assert_eq!(PdfDocument::soft_hyphen_seam(em, 14.0, -30.0), SoftHyphenSeam::Close);
        assert_eq!(PdfDocument::soft_hyphen_seam(em, 0.41, -39.9), SoftHyphenSeam::Keep);
        assert_eq!(PdfDocument::soft_hyphen_seam(em, -2.9, -25.0), SoftHyphenSeam::Keep);
        assert_eq!(PdfDocument::soft_hyphen_seam(em, 5.9, -30.0), SoftHyphenSeam::Keep);
        assert_eq!(PdfDocument::soft_hyphen_seam(em, 0.0, 0.0), SoftHyphenSeam::Contiguous);
    }
}

#[test]
fn test_cw_boundary_split_theorem_number() {
    // "Theorem1.7": 10 chars, 7 widths → split before '1' ~keep
    let span = make_decimal_span("Theorem1.7", vec![11.2, 8.9, 7.4, 8.1, 6.6, 7.4, 13.4], 83.8, 14.3);
    let result = PdfDocument::char_widths_boundary_split(&span);
    assert_eq!(result, Some(7)); // byte 7 = '1' ~keep
}

#[test]
fn test_cw_boundary_split_let_capital() {
    // "LetC": 4 chars, 3 widths — lower→upper boundary → split at 'C'
    // (represents two CID text runs "Let" + "C" concatenated) ~keep
    let span = make_decimal_span("LetC", vec![7.3, 5.2, 4.5], 26.7, 12.0);
    let result = PdfDocument::char_widths_boundary_split(&span);
    assert_eq!(result, Some(3)); // byte 3 = 'C' ~keep
}

#[test]
fn test_cw_boundary_no_split_already_space() {
    // "Theorem 1.1": 7 widths, char at idx 7 is space → no split ~keep
    let span = make_decimal_span("Theorem 1.1", vec![9.3, 7.5, 6.1, 6.7, 5.5, 6.1, 11.2], 80.0, 12.0);
    assert!(PdfDocument::char_widths_boundary_split(&span).is_none());
}

#[test]
fn test_cw_boundary_no_split_matching_count() {
    // "hello" with 5 widths: no mismatch ~keep
    let span = make_decimal_span("hello", vec![5.0, 5.0, 5.0, 5.0, 5.0], 25.0, 12.0);
    assert!(PdfDocument::char_widths_boundary_split(&span).is_none());
}

#[test]
fn test_cw_boundary_no_split_nonascii_boundary() {
    // "Marysia Prus-Gł": boundary char is 'ł' (non-ASCII) → no split ~keep
    let span = make_decimal_span("Marysia Prus-Gł", vec![5.0; 14], 80.0, 12.0);
    assert!(PdfDocument::char_widths_boundary_split(&span).is_none());
}

#[test]
fn test_push_span_text_splits_let_capital() {
    // Lower→upper boundary: "LetC" splits to "Let C" (space inserted at 'C') ~keep
    let span = make_decimal_span("LetC", vec![7.3, 5.2, 4.5], 26.7, 12.0);
    let mut out = String::new();
    PdfDocument::push_span_text(&mut out, &span);
    assert_eq!(out, "Let C");
}

#[test]
fn test_push_span_text_splits_theorem_number() {
    let span = make_decimal_span("Theorem1.7", vec![11.2, 8.9, 7.4, 8.1, 6.6, 7.4, 13.4], 83.8, 14.3);
    let mut out = String::new();
    PdfDocument::push_span_text(&mut out, &span);
    assert_eq!(out, "Theorem 1.7");
}

#[test]
fn test_should_insert_space_overlapping() {
    let prev = make_test_span("Hello", 0.0, 100.0, 50.0, 12.0);
    let current = make_test_span("World", 40.0, 100.0, 50.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&prev, &current));
}

#[test]
fn test_should_insert_space_zero_font_size() {
    let prev = make_test_span("A", 0.0, 100.0, 10.0, 0.0);
    let current = make_test_span("B", 15.0, 100.0, 10.0, 0.0);
    let _ = PdfDocument::should_insert_space(&prev, &current);
}

#[test]
fn test_should_insert_space_large_font() {
    let prev = make_test_span("A", 0.0, 100.0, 100.0, 72.0);
    let current = make_test_span("B", 120.0, 100.0, 100.0, 72.0);
    assert!(PdfDocument::should_insert_space(&prev, &current));
}

// SEG-KO: a Sino-Korean numeral hugs its counter ("1만년"), so a tightly
// typeset Hangul↔digit boundary must NOT get a forced space. ~keep
#[test]
fn test_should_insert_space_hangul_digit_no_space() {
    let one = make_test_span("1", 0.0, 100.0, 8.0, 12.0);
    let man = make_test_span("만", 8.5, 100.0, 12.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&one, &man));
    let nyeon = make_test_span("년", 0.0, 100.0, 12.0, 12.0);
    let two = make_test_span("2", 12.5, 100.0, 8.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&nyeon, &two));
}

// The Hangul exception must NOT relax the Chinese ideograph↔digit split
// ("神鹰集团" + "2015" → separate tokens, issue 484). ~keep
#[test]
fn test_should_insert_space_ideograph_digit_still_splits() {
    let tuan = make_test_span("团", 0.0, 100.0, 12.0, 12.0);
    let year = make_test_span("2", 12.5, 100.0, 8.0, 12.0);
    assert!(PdfDocument::should_insert_space(&tuan, &year));
}

// SEG-INDIC: clause punctuation hugs the preceding Brahmic-script word, so a
// wide post-syllable advance must not float a danda / comma / colon off as
// its own token. Latin keeps its spacing (no regression). ~keep
#[test]
fn test_should_insert_space_indic_clause_punct_hugs() {
    let beng = make_test_span("ী", 0.0, 100.0, 12.0, 12.0);
    let danda = make_test_span("।", 15.0, 100.0, 6.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&beng, &danda));
    let deva = make_test_span("ी", 0.0, 100.0, 12.0, 12.0);
    let comma = make_test_span(",", 15.0, 100.0, 5.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&deva, &comma));
    // Latin word + comma at the same gap STILL gets a space (Indic-scoped). ~keep
    let latin = make_test_span("word", 0.0, 100.0, 12.0, 12.0);
    let comma2 = make_test_span(",", 15.0, 100.0, 5.0, 12.0);
    assert!(PdfDocument::should_insert_space(&latin, &comma2));
}

// SEG-KO: a Hangul eojeol that wrapped mid-syllable rejoins with no break;
// an eojeol-boundary wrap (text already ends with a space) still separates. ~keep
#[test]
fn test_hangul_midword_line_wrap() {
    let prev = make_test_span("집고양", 480.0, 110.0, 36.0, 12.0);
    let next = make_test_span("이의", 50.0, 95.0, 24.0, 12.0);
    assert!(PdfDocument::hangul_midword_line_wrap("…집고양", &prev, &next));
    assert!(!PdfDocument::hangul_midword_line_wrap("…했다 ", &prev, &next));
    let latin = make_test_span("the", 50.0, 95.0, 24.0, 12.0);
    assert!(!PdfDocument::hangul_midword_line_wrap("…집고양", &prev, &latin));
}

// -----------------------------------------------------------------
// PdfDocument::contains_rect_with_tolerance
//
// Pins the table-retain tolerance behaviour: spans whose f32
// right-edge drifts a fraction of a point past the table bbox
// (due to accumulated width-sum error) must still count as
// contained, but spans that actually extend beyond the table
// must not. Each test's first block is a geometry sanity check
// so a Rect::new construction mistake fails loudly rather than
// silently exercising the wrong geometry.
// ----------------------------------------------------------------- ~keep
#[test]
fn contains_rect_with_tolerance_absorbs_subpixel_drift() {
    use crate::geometry::Rect;
    let table = Rect::new(0.0, 0.0, 100.0, 100.0);
    let drifted = Rect::new(10.0, 10.0, 90.02, 80.0);

    // Geometry sanity: drifted span right-edge should sit ~0.02pt
    // past table right-edge. If this fails, the test construction
    // is wrong, not the tolerance logic. Tolerance is 1e-4pt
    // because `0.02f32` is not representable exactly — the
    // observed drift lands within ~4e-6 of 0.02. ~keep
    assert!(
        (drifted.right() - table.right() - 0.02).abs() < 1e-4,
        "drifted span right-edge should be 0.02pt past table right-edge; got drift = {}",
        drifted.right() - table.right()
    );
    assert_eq!(drifted.left(), 10.0, "span should start at x=10");
    assert_eq!(drifted.top(), 10.0, "span should start at y=10");
    assert_eq!(drifted.bottom(), 90.0, "span should end at y=90");

    assert!(PdfDocument::contains_rect_with_tolerance(&table, &drifted, 0.1));
}

#[test]
fn contains_rect_with_tolerance_rejects_genuinely_outside() {
    use crate::geometry::Rect;
    let table = Rect::new(0.0, 0.0, 100.0, 100.0);
    let outside = Rect::new(10.0, 10.0, 91.0, 80.0);

    assert!(
        (outside.right() - table.right() - 1.0).abs() < 1e-6,
        "outside span right-edge should be 1.0pt past table right-edge; got drift = {}",
        outside.right() - table.right()
    );

    assert!(!PdfDocument::contains_rect_with_tolerance(&table, &outside, 0.1));
}

#[test]
fn contains_rect_with_tolerance_accepts_fully_inside() {
    use crate::geometry::Rect;
    let table = Rect::new(0.0, 0.0, 100.0, 100.0);
    let inside = Rect::new(10.0, 10.0, 80.0, 80.0);

    assert!(
        inside.left() > table.left()
            && inside.right() < table.right()
            && inside.top() > table.top()
            && inside.bottom() < table.bottom(),
        "control span should be strictly inside the table"
    );

    assert!(PdfDocument::contains_rect_with_tolerance(&table, &inside, 0.1));
}

/// Regression test (pdfa_036): span filtering must use per-cell
/// bboxes, not the coarser outer table bbox.
///
/// Before the fix, `span_in_table` filtered by `table.bbox`, which could
/// be wider than the union of the actual cell bboxes. Paragraph text that
/// happened to fall inside the table's outer bbox was silently dropped even
/// though no cell claimed it, causing content loss (the "(HLA)/(KSL)"
/// paragraph in pdfa_036 disappeared).
///
/// After the fix, only spans inside at least one *cell* bbox are removed
/// from the flow. Spans inside the outer table bbox but outside all cells
/// (i.e. in a gap or margin) are preserved.
#[test]
fn cell_bbox_filter_preserves_span_in_outer_bbox_gap() {
    use crate::geometry::Rect;
    use crate::structure::table_extractor::{Table, TableCell, TableRow};

    // A table whose outer bbox is [0, 0] – [200, 100].
    // Two non-adjacent cells leave a horizontal gap at x=90..110 — that
    // gap is inside the outer bbox but not inside any cell. ~keep
    let mut table = Table::new();
    let mut row = TableRow::new(false);
    row.cells.push(TableCell {
        text: "left".to_string(),
        spans: vec![],
        colspan: 1,
        rowspan: 1,
        mcids: vec![],
        bbox: Some(Rect::new(0.0, 0.0, 90.0, 100.0)),
        is_header: false,
    });
    row.cells.push(TableCell {
        text: "right".to_string(),
        spans: vec![],
        colspan: 1,
        rowspan: 1,
        mcids: vec![],
        bbox: Some(Rect::new(110.0, 0.0, 90.0, 100.0)),
        is_header: false,
    });
    table.add_row(row);
    table.bbox = Some(Rect::new(0.0, 0.0, 200.0, 100.0));

    const TOL: f32 = 0.1;

    let span_cell = Rect::new(10.0, 10.0, 50.0, 20.0);
    let in_any_cell = table.rows.iter().any(|r| {
        r.cells.iter().any(|c| {
            c.bbox
                .is_some_and(|b| PdfDocument::contains_rect_with_tolerance(&b, &span_cell, TOL))
        })
    });
    assert!(in_any_cell, "span inside a cell bbox must be identified as in-table");

    let span_gap = Rect::new(95.0, 10.0, 10.0, 20.0);

    // 1. Outer-bbox filter (the OLD, incorrect approach) would classify it as in-table. ~keep
    let in_outer_bbox = PdfDocument::contains_rect_with_tolerance(&table.bbox.unwrap(), &span_gap, TOL);
    assert!(
        in_outer_bbox,
        "gap span must be inside the outer table bbox (precondition for the bug to trigger)"
    );

    // 2. Cell-bbox filter (the NEW, correct approach) must NOT classify it as in-table. ~keep
    let in_any_cell_gap = table.rows.iter().any(|r| {
        r.cells.iter().any(|c| {
            c.bbox
                .is_some_and(|b| PdfDocument::contains_rect_with_tolerance(&b, &span_gap, TOL))
        })
    });
    assert!(
        !in_any_cell_gap,
        "gap span must NOT be inside any cell bbox — cell-bbox filter must preserve it"
    );
}

#[test]
fn reorder_same_line_runs_preserves_disjoint_x_rows() {
    use crate::geometry::Rect;
    use crate::layout::TextSpan;

    // Two rows close enough in Y to pass the existing same_line_threshold:
    // Δy = 4.5 and fs = 10, so threshold = 5.0.
    // They are disjoint in X (gap of 225pt = 22.5 * fs, well over the
    // SAME_LINE_REORDER_MAX_GAP_FACTOR = 3.0 ceiling). The helper must
    // not X-sort them into [skersey, VerDate]; it must preserve the
    // row-aware order. ~keep
    let mut spans = vec![
        TextSpan {
            text: "VerDate".to_string(),
            bbox: Rect::new(350.0, 200.0, 85.0, 10.0),
            font_size: 10.0,
            sequence: 0,
            ..Default::default()
        },
        TextSpan {
            text: "skersey".to_string(),
            bbox: Rect::new(50.0, 195.5, 75.0, 10.0),
            font_size: 10.0,
            sequence: 1,
            ..Default::default()
        },
    ];

    PdfDocument::reorder_same_line_runs(&mut spans);

    let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, vec!["VerDate", "skersey"]);
}

#[test]
fn reorder_same_line_runs_orders_suffix_superscript_by_x() {
    use crate::geometry::Rect;
    use crate::layout::TextSpan;

    // Row-aware/Y-desc order can put the superscript first because it
    // sits higher. The tentative X-gap validation must not reject this
    // legitimate mixed-baseline run; the X-sorted gaps are 15pt and 0pt
    // at max_fs=14, both well under 3.0 * 14 = 42. Final order should
    // be normal left-to-right text. ~keep
    let mut spans = vec![
        TextSpan {
            text: "th".to_string(),
            bbox: Rect::new(180.0, 205.0, 10.0, 10.0),
            font_size: 10.0,
            sequence: 0,
            ..Default::default()
        },
        TextSpan {
            text: "September".to_string(),
            bbox: Rect::new(100.0, 200.0, 50.0, 14.0),
            font_size: 14.0,
            sequence: 1,
            ..Default::default()
        },
        TextSpan {
            text: "11".to_string(),
            bbox: Rect::new(165.0, 200.0, 15.0, 14.0),
            font_size: 14.0,
            sequence: 2,
            ..Default::default()
        },
    ];

    PdfDocument::reorder_same_line_runs(&mut spans);

    let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, vec!["September", "11", "th"]);
}

#[test]
fn reorder_same_line_runs_reads_equal_height_vertical_columns_right_to_left() {
    let mut left = make_test_span("left", 100.0, 500.0, 20.0, 20.0);
    left.wmode = 1;
    let mut right = make_test_span("right", 130.0, 500.0, 20.0, 20.0);
    right.wmode = 1;
    let mut spans = vec![left.clone(), right.clone()];

    PdfDocument::reorder_same_line_runs(&mut spans);

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["right", "left"]);

    let horizontal = make_test_span("horizontal", 115.0, 500.0, 10.0, 20.0);
    let mut mixed = vec![right, horizontal, left];
    PdfDocument::reorder_same_line_runs(&mut mixed);
    let texts: Vec<&str> = mixed.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["left", "horizontal", "right"]);
}

#[test]
fn reorder_same_line_runs_de_interleaves_two_stacked_lines() {
    use crate::geometry::Rect;
    use crate::layout::TextSpan;

    // Two lines the same-line tolerance merged into one band: at fs=10 the
    // threshold is max(10*1.2, 10*0.3)=12, and the lines are 8pt apart — so
    // they group as one run, yet 8 > 0.5*fs (=5) makes them TWO stacked rows
    // of two spans each. Their X-extents overlap, so a flat X-sort would
    // interleave them word-by-word ("The Story Book Review"). The
    // de-interleave path must instead order (Y-desc, then X) so each real
    // line stays contiguous: line one ("The Book") then line two
    // ("Story Review"). Input is given in the interleaved X order the
    // row-aware sort would produce. ~keep
    let span = |t: &str, x: f32, y: f32, w: f32, seq: usize| TextSpan {
        text: t.to_string(),
        bbox: Rect::new(x, y, w, 10.0),
        font_size: 10.0,
        sequence: seq,
        ..Default::default()
    };
    let mut spans = vec![
        span("The", 100.0, 200.0, 30.0, 0),
        span("Story", 110.0, 192.0, 40.0, 1),
        span("Book", 140.0, 200.0, 40.0, 2),
        span("Review", 150.0, 192.0, 55.0, 3),
    ];

    PdfDocument::reorder_same_line_runs(&mut spans);

    let texts: Vec<&str> = spans.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["The", "Book", "Story", "Review"],
        "stacked lines must de-interleave, not X-sort into one fake line"
    );
}

/// A ligature glyph drawn as its own run inside one word ("di" + "ﬀ" + "erent") is
/// separated from its neighbours by kerning slightly above the ordinary word-gap
/// threshold; it must not read as a word break (#2322).
#[test]
fn test_should_insert_space_keeps_a_tight_ligature_run_inside_a_word() {
    let before = make_test_span("di", 72.0, 700.0, 10.0, 12.0);
    let ligature = make_test_span("\u{FB00}", 84.0, 700.0, 7.0, 12.0); // 2pt = 0.17em gap ~keep
    let after = make_test_span("erent", 93.0, 700.0, 30.0, 12.0); // 2pt gap ~keep
    assert!(!PdfDocument::should_insert_space(&before, &ligature));
    assert!(!PdfDocument::should_insert_space(&ligature, &after));
}

/// The same relaxed threshold must not weld two words: a real space-sized gap
/// after a word-final ligature still separates them.
#[test]
fn test_should_insert_space_still_separates_words_around_a_ligature() {
    let word = make_test_span("sta\u{FB00}", 72.0, 700.0, 25.0, 12.0);
    let next = make_test_span("only", 100.0, 700.0, 20.0, 12.0); // 3pt = 0.25em gap ~keep
    assert!(PdfDocument::should_insert_space(&word, &next));
    let ligature_start = make_test_span("\u{FB01}nal", 100.0, 700.0, 20.0, 12.0);
    let prev = make_test_span("the", 72.0, 700.0, 25.0, 12.0);
    assert!(PdfDocument::should_insert_space(&prev, &ligature_start));
}

/// A word-final ligature inside a longer run ("staﬀ") is not a bare ligature run, so
/// a gap only slightly above the ordinary threshold still separates the next word.
#[test]
fn test_should_insert_space_after_a_word_final_ligature_uses_the_ordinary_gap() {
    let word = make_test_span("sta\u{FB00}", 72.0, 700.0, 25.0, 12.0);
    let next = make_test_span("only", 99.5, 700.0, 20.0, 12.0); // 2.5pt = 0.21em gap ~keep
    assert!(PdfDocument::should_insert_space(&word, &next));
}

/// The relaxed ligature gap is 0.225 em (0.15 em x 1.5), 2.7pt at 12pt: a gap just inside it
/// keeps a ligature code point in its word and a gap just outside it separates the words (#2689).
#[test]
fn test_should_insert_space_ligature_window_edges() {
    let before = make_test_span("di", 72.0, 700.0, 10.0, 12.0); // right edge 82
    let ligature = |gap: f32| make_test_span("\u{FB00}", 82.0 + gap, 700.0, 7.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&before, &ligature(2.6)));
    assert!(PdfDocument::should_insert_space(&before, &ligature(2.8)));
    let after = |gap: f32| make_test_span("erent", 89.0 + gap, 700.0, 30.0, 12.0); // ligature right edge 89
    let lig = make_test_span("\u{FB00}", 82.0, 700.0, 7.0, 12.0);
    assert!(!PdfDocument::should_insert_space(&lig, &after(2.6)));
    assert!(PdfDocument::should_insert_space(&lig, &after(2.8)));
}

/// Every code point of the block relaxes the same way, `\u{FB05}` and `\u{FB06}` included.
#[test]
fn test_should_insert_space_relaxes_every_ligature_code_point_alike() {
    for code in '\u{FB00}'..='\u{FB06}' {
        let before = make_test_span("di", 72.0, 700.0, 10.0, 12.0);
        let ligature = make_test_span(&code.to_string(), 84.6, 700.0, 7.0, 12.0); // 2.6pt gap
        assert!(
            !PdfDocument::should_insert_space(&before, &ligature),
            "U+{:04X}",
            code as u32
        );
    }
}

/// A span that is literally `fi`, `ff` or `fl` carries no provenance from a ligature glyph, so on the
/// preceding side it keeps the ordinary 0.15 em gap: shell `fi` + `done`, `fl oz`, a dynamic `ff`.
#[test]
fn test_should_insert_space_keeps_literal_ligature_letters_apart_from_the_next_word() {
    for (letters, next) in [("fi", "done"), ("fl", "oz"), ("ff", "only"), ("ffi", "cult")] {
        let word = make_test_span(letters, 72.0, 700.0, 10.0, 12.0); // right edge 82
        let following = make_test_span(next, 84.4, 700.0, 20.0, 12.0); // 2.4pt = 0.2 em
        assert!(PdfDocument::should_insert_space(&word, &following), "{letters} {next}");
    }
}

/// A ligature glyph that the decoder expanded to the letters "ff" is a ligature run like the code point
/// is: "di", "ff", "erent" with a 2pt gap (0.17 em) on each side read as one word (GH#2718).
#[test]
fn test_should_insert_space_joins_an_expanded_ligature_on_both_sides() {
    let before = make_test_span("di", 72.0, 700.0, 10.0, 12.0); // right edge 82
    let mut ligature = make_test_span("ff", 84.0, 700.0, 7.0, 12.0); // 2pt gap, right edge 91
    ligature.ligature_glyph = true;
    let after = make_test_span("erent", 93.0, 700.0, 30.0, 12.0); // 2pt gap
    assert!(!PdfDocument::should_insert_space(&before, &ligature));
    assert!(!PdfDocument::should_insert_space(&ligature, &after));
}

/// Control: an "ff" run that is not an expanded ligature keeps the ordinary 0.15 em gap on both sides,
/// so it does not weld the words around it. The letters alone never relax the gap.
#[test]
fn test_should_insert_space_keeps_a_plain_ff_run_between_words() {
    let before = make_test_span("the", 72.0, 700.0, 20.0, 12.0); // right edge 92
    let plain = make_test_span("ff", 94.0, 700.0, 7.0, 12.0); // 2pt gap, right edge 101
    let after = make_test_span("only", 103.0, 700.0, 20.0, 12.0); // 2pt gap
    assert!(PdfDocument::should_insert_space(&before, &plain));
    assert!(PdfDocument::should_insert_space(&plain, &after));
}

/// The mark relaxes the gap by the same factor as the code point, so the window edges match:
/// just inside 0.225 em joins the word, just outside separates the words.
#[test]
fn test_should_insert_space_expanded_ligature_window_edges() {
    let before = make_test_span("di", 72.0, 700.0, 10.0, 12.0); // right edge 82
    let ligature = |gap: f32| {
        let mut span = make_test_span("ff", 82.0 + gap, 700.0, 7.0, 12.0);
        span.ligature_glyph = true;
        span
    };
    assert!(!PdfDocument::should_insert_space(&before, &ligature(2.6)));
    assert!(PdfDocument::should_insert_space(&before, &ligature(2.8)));
}

/// Text added to a marked "ff" run after the decode ends the ligature rule: a drop-cap initial
/// prepended by the drop-cap merge makes the run "Off", no longer the one glyph the decoder expanded,
/// so the gap before the next run is the ordinary 0.15 em, not the 0.225 em a ligature edge allows.
/// Red while the gap check read the mark alone. (The sub/superscript merge cannot reach such a run:
/// it takes no two-letter lowercase base.)
#[test]
fn test_a_drop_cap_prepended_to_an_expanded_ligature_ends_the_relaxed_gap() {
    let initial = make_test_span("O", 72.0, 100.0, 24.0, 36.0); // right edge 96
    let mut ligature = make_test_span("ff", 96.0, 100.0, 7.0, 12.0); // right edge 103
    ligature.ligature_glyph = true;
    let mut spans = vec![initial, ligature];
    PdfDocument::merge_drop_cap_initials(&mut spans);
    assert_eq!(spans.len(), 1, "{spans:?}");
    assert_eq!(spans[0].text, "Off");
    let right = spans[0].bbox.x + spans[0].bbox.width;
    let next = make_test_span("ice", right + 2.6, 100.0, 15.0, 12.0); // 2.6 pt gap, 0.217 em
    assert!(PdfDocument::should_insert_space(&spans[0], &next), "{spans:?}");
}

/// A literal `fi`, `fl`, `ff`, `ffi`, `ffl` or `st` on the current side carries no ligature provenance, so
/// it keeps the ordinary 0.15 em gap: "done" + "fi" 2.4pt (0.2 em) apart are two words (#2689).
#[test]
fn test_should_insert_space_keeps_literal_ligature_letters_apart_from_the_previous_word() {
    for letters in ["fi", "fl", "ff", "ffi", "ffl", "st"] {
        let word = make_test_span("done", 72.0, 700.0, 20.0, 12.0); // right edge 92
        let literal = make_test_span(letters, 94.4, 700.0, 7.0, 12.0); // 2.4pt = 0.2 em
        assert!(PdfDocument::should_insert_space(&word, &literal), "done {letters}");
    }
}

/// Every ligature a glyph can expand to, `st` (what U+FB05 and U+FB06 decode to) included, joins the
/// word on both sides once the decoder has marked the span, at the same 0.17 em gap (#2689).
#[test]
fn test_should_insert_space_joins_every_expanded_ligature_on_both_sides() {
    for letters in ["ff", "fi", "fl", "ffi", "ffl", "st"] {
        let before = make_test_span("di", 72.0, 700.0, 10.0, 12.0); // right edge 82
        let mut ligature = make_test_span(letters, 84.0, 700.0, 7.0, 12.0); // 2pt gap, right edge 91
        ligature.ligature_glyph = true;
        let after = make_test_span("erent", 93.0, 700.0, 30.0, 12.0); // 2pt gap
        assert!(
            !PdfDocument::should_insert_space(&before, &ligature),
            "{letters} before"
        );
        assert!(!PdfDocument::should_insert_space(&ligature, &after), "{letters} after");
        ligature.ligature_glyph = false;
        assert!(
            PdfDocument::should_insert_space(&before, &ligature),
            "literal {letters} before"
        );
        assert!(
            PdfDocument::should_insert_space(&ligature, &after),
            "literal {letters} after"
        );
    }
}

/// A ligature code point on the preceding side relaxes the gap to the next run, for the whole block
/// U+FB00..U+FB06 and not only U+FB00: 2.6pt is 0.217 em.
#[test]
fn test_should_insert_space_relaxes_every_ligature_code_point_on_the_previous_side() {
    for code in '\u{FB00}'..='\u{FB06}' {
        let ligature = make_test_span(&code.to_string(), 72.0, 700.0, 7.0, 12.0); // right edge 79
        let after = make_test_span("erent", 81.6, 700.0, 30.0, 12.0); // 2.6pt gap
        assert!(
            !PdfDocument::should_insert_space(&ligature, &after),
            "U+{:04X}",
            code as u32
        );
    }
}

/// Two OCR words of unrelated estimated sizes (`And` at 13.12 pt, `welcomes` at
/// 8.97 pt) with a gap that is a word space at the smaller size. The larger
/// size raised the threshold above the real gap and fused them.
#[test]
fn should_insert_space_scales_by_the_smaller_font() {
    let prev = make_test_span("And", 100.0, 500.0, 20.0, 13.12);
    let current = make_test_span("welcomes", 121.6, 500.0, 40.0, 8.97);

    assert!(PdfDocument::should_insert_space(&prev, &current));
}

#[test]
fn should_insert_space_falls_back_to_the_larger_font_when_a_size_is_missing() {
    let prev = make_test_span("And", 100.0, 500.0, 20.0, 0.0);
    let current = make_test_span("welcomes", 100.0 + 20.0 + 1.6, 500.0, 40.0, 8.97);

    assert_eq!(
        PdfDocument::should_insert_space(&prev, &current),
        PdfDocument::should_insert_space(&make_test_span("And", 100.0, 500.0, 20.0, 8.97), &current)
    );
}

/// Two Han or kana runs half an em apart get no space between them: those scripts write no space between words.
/// Ideographs of Extensions C and D count as Han too. The Latin control at the same gap gets one. ~keep
#[test]
fn test_should_insert_space_han_and_kana_neighbours_stay_joined_at_a_word_sized_gap() {
    let latin_prev = make_test_span("ab", 0.0, 100.0, 12.0, 12.0);
    let latin_next = make_test_span("cd", 18.0, 100.0, 12.0, 12.0);
    assert!(PdfDocument::should_insert_space(&latin_prev, &latin_next));
    for (first, second) in [
        ("\u{56E2}", "\u{96C6}"),
        ("\u{3042}", "\u{3044}"),
        ("\u{30A2}", "\u{30A4}"),
        ("\u{2A700}", "\u{2B740}"),
    ] {
        let prev = make_test_span(first, 0.0, 100.0, 12.0, 12.0);
        let current = make_test_span(second, 18.0, 100.0, 12.0, 12.0);
        assert!(
            !PdfDocument::should_insert_space(&prev, &current),
            "{first} then {second}"
        );
    }
}
/// An ideograph of Extension C tight against a Latin run gets a space on either side of it, as an ideograph of
/// the main block does. Two Latin runs that touch get none. ~keep
#[test]
fn test_should_insert_space_between_an_extension_c_ideograph_and_a_touching_latin_run() {
    let latin = make_test_span("ab", 0.0, 100.0, 12.0, 12.0);
    assert!(!PdfDocument::should_insert_space(
        &latin,
        &make_test_span("cd", 12.0, 100.0, 12.0, 12.0)
    ));
    for han in ["\u{56E2}", "\u{2A700}"] {
        assert!(
            PdfDocument::should_insert_space(&latin, &make_test_span(han, 12.0, 100.0, 12.0, 12.0)),
            "Latin then {han}"
        );
        assert!(
            PdfDocument::should_insert_space(
                &make_test_span(han, 0.0, 100.0, 12.0, 12.0),
                &make_test_span("cd", 12.0, 100.0, 12.0, 12.0)
            ),
            "{han} then Latin"
        );
    }
}

/// Ideographs of Extensions G, H and J are Han too: a touching Latin run gets a space, and two of them half an em
/// apart get none. ~keep
#[test]
fn test_should_insert_space_reads_extensions_g_h_and_j_as_han() {
    let latin = make_test_span("ab", 0.0, 100.0, 12.0, 12.0);
    let mut got = Vec::new();
    for han in ["\u{30000}", "\u{31350}", "\u{323B0}"] {
        got.push((
            han,
            PdfDocument::should_insert_space(&latin, &make_test_span(han, 12.0, 100.0, 12.0, 12.0)),
            PdfDocument::should_insert_space(
                &make_test_span(han, 0.0, 100.0, 12.0, 12.0),
                &make_test_span(han, 18.0, 100.0, 12.0, 12.0),
            ),
        ));
    }
    let want: Vec<(&str, bool, bool)> = ["\u{30000}", "\u{31350}", "\u{323B0}"]
        .iter()
        .map(|han| (*han, true, false))
        .collect();
    assert_eq!(got, want, "(ideograph, space after Latin, space between two)");
}

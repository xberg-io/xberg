use super::*;

/// The soft-hyphenation control: `auto` + `matic` (from a line broken as `auto-` /
/// `matic`) is a genuine mid-word wrap with no witness and no static-list entry, so
/// the hyphen must still be dropped on rejoin.
///
/// Neutralisation that must break this test: widen the static list or witness lookup
/// to a prefix/suffix match instead of the exact-pair comparison.
#[test]
fn should_preserve_lexical_hyphen_false_for_genuine_soft_hyphenation() {
    let witnesses = HyphenWitnesses::default();

    assert!(!should_preserve_lexical_hyphen("auto", "matic", &witnesses));
}

/// Char-boundary regression: a non-ASCII word sitting next to a mid-run hyphen must
/// not panic. This repo has a documented history of char-boundary panics from byte
/// slicing a `&str`; `collect_hyphen_witnesses` must only ever slice by `char`.
///
/// Neutralisation that must break this test: rewrite the left/right run extraction
/// with byte-offset string slicing (e.g. `&text[..byte_index]`) instead of the
/// char-safe `Vec<char>` scan.
#[test]
fn collect_hyphen_witnesses_does_not_panic_on_non_ascii_word_boundaries() {
    let pages = vec![vec![seg("café-terrasse is open déjà-vu style", 0.0, 0.0)]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(
        witnesses.contains(&("café".to_string(), "terrasse".to_string())),
        "a non-ASCII word must still be witnessed: got {witnesses:?}"
    );
}

/// GH#1591: a word attested standalone elsewhere in the document is collected as
/// a witness, even though its OTHER occurrence sits directly in front of a
/// ligature-space candidate pattern ("bedrijf is") that must not weld it.
#[test]
fn collect_word_witnesses_finds_a_standalone_occurrence_elsewhere() {
    let pages = vec![vec![
        seg("bedrijf is gesloten", 0.0, 0.0),
        seg("het bedrijf verkocht apparatuur", 0.0, 0.0),
    ]];

    let witnesses = collect_word_witnesses(&pages);

    assert!(
        witnesses.contains("bedrijf"),
        "bedrijf must be witnessed by its ordinary-prose occurrence: got {witnesses:?}"
    );
}

/// The load-bearing negative for #1591: a fragment that appears ONLY as one half
/// of a ligature-space candidate pattern must never witness itself, or every
/// genuine decomposed ligature (e.g. `f irst`) would become unrepairable the
/// moment its own halves are long enough to pass the length guard.
///
/// Neutralisation that must break this test: collect witnesses via a naive
/// `split_whitespace()` over every segment with no candidate-pattern exclusion.
#[test]
fn collect_word_witnesses_does_not_witness_its_own_candidate_halves() {
    let pages = vec![vec![seg("f irst eff iciently", 0.0, 0.0)]];

    let witnesses = collect_word_witnesses(&pages);

    assert!(
        !witnesses.contains("irst") && !witnesses.contains("eff") && !witnesses.contains("iciently"),
        "a candidate pattern's own fragments must not self-witness: got {witnesses:?}"
    );
}

/// A word used twice, once as a candidate's left half and once in an ordinary
/// position, is still witnessed via its non-candidate occurrence -- the exclusion
/// applies per-occurrence, not to the word everywhere it appears in the document.
#[test]
fn collect_word_witnesses_witnesses_a_word_used_twice_once_as_a_candidate() {
    let pages = vec![vec![seg("relief for relief workers arrived", 0.0, 0.0)]];

    let witnesses = collect_word_witnesses(&pages);

    assert!(
        witnesses.contains("relief"),
        "the second, non-candidate occurrence of relief must still witness it: got {witnesses:?}"
    );
}

/// Length guard mirroring `MIN_HYPHEN_WITNESS_WORD_LEN`: a single-letter fragment
/// must never count as its own witness.
#[test]
fn collect_word_witnesses_ignores_single_letter_fragments() {
    let pages = vec![vec![seg("a b c", 0.0, 0.0)]];

    let witnesses = collect_word_witnesses(&pages);

    assert!(
        witnesses.is_empty(),
        "single-letter tokens must never be witnesses: got {witnesses:?}"
    );
}

/// End-to-end (#1591): `apply_text_repair_to_structure_tree_paragraphs` must
/// forward the document's word witnesses into `repair_ligature_spaces`, not just
/// its hyphen witnesses.
///
/// Neutralisation that must break this test: pass `WordWitnesses::default()` to
/// `fused_text_repairs` instead of `witnesses.words` in
/// `apply_text_repair_to_structure_tree_paragraphs`.
fn with_inferred_spaces(mut segment: SegmentData) -> SegmentData {
    segment.inferred_space_offsets = segment.text.match_indices(' ').map(|(offset, _)| offset).collect();
    segment
}

#[test]
fn segments_to_paragraphs_preserves_a_witnessed_ligature_space_boundary() {
    let segments = vec![with_inferred_spaces(seg("bedrijf is gesloten", 0.0, 200.0))];
    let witnesses = TextRepairWitnesses {
        hyphens: HyphenWitnesses::default(),
        words: ["bedrijf".to_string()].into_iter().collect(),
        ocr_text: false,
    };

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &witnesses);

    assert_eq!(paragraph_segment_text(&paragraphs[0]), "bedrijf is gesloten");
}

/// An encoded space is a real word boundary and stays split even with no witnesses. An inferred
/// glyph-gap space at the same pattern is still welded (#4256).
#[test]
fn segments_to_paragraphs_welds_only_an_inferred_ligature_space_boundary() {
    let encoded = segments_to_paragraphs(
        vec![seg("bedrijf is gesloten", 0.0, 200.0)],
        &[(11.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );
    assert_eq!(paragraph_segment_text(&encoded[0]), "bedrijf is gesloten");

    let inferred = segments_to_paragraphs(
        vec![with_inferred_spaces(seg("bedrijf is gesloten", 0.0, 200.0))],
        &[(11.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );
    assert_eq!(paragraph_segment_text(&inferred[0]), "bedrijfis gesloten");
}

/// A monospace face spaces every glyph alike, so `bedrijf is` is two words even when its space is
/// inferred; the same inferred gap in a proportional face still welds.
#[test]
fn segments_to_paragraphs_keeps_a_space_after_f_in_monospace_text() {
    for (monospace, expected) in [(true, "bedrijf is gesloten"), (false, "bedrijfis gesloten")] {
        let mut segment = with_inferred_spaces(seg("bedrijf is gesloten", 0.0, 200.0));
        segment.is_monospace = monospace;

        let paragraphs = segments_to_paragraphs(vec![segment], &[(11.0, None)], &[], &TextRepairWitnesses::default());

        assert_eq!(paragraph_segment_text(&paragraphs[0]), expected);
    }
}

#[test]
fn test_has_font_size_variation_empty() {
    assert!(!has_font_size_variation(&[]));
}

#[test]
fn test_has_font_size_variation_single_size() {
    let paragraphs = vec![para_with_font_size(12.0), para_with_font_size(12.0)];
    assert!(!has_font_size_variation(&paragraphs));
}

#[test]
fn test_has_font_size_variation_different_sizes() {
    let paragraphs = vec![para_with_font_size(12.0), para_with_font_size(18.0)];
    assert!(has_font_size_variation(&paragraphs));
}

#[test]
fn test_has_font_size_variation_small_difference_ignored() {
    let paragraphs = vec![para_with_font_size(12.0), para_with_font_size(12.3)];
    assert!(!has_font_size_variation(&paragraphs));
}

#[test]
fn test_has_font_size_variation_zero_sizes_ignored() {
    let paragraphs = vec![para_with_font_size(0.0), para_with_font_size(0.0)];
    assert!(!has_font_size_variation(&paragraphs));
}

#[test]
fn test_include_headers_clears_page_header_furniture() {
    let mut paras = vec![furniture_para_with_class(LayoutHintClass::PageHeader)];
    un_mark_layout_furniture_per_config(&mut paras, true, false, false);
    assert!(
        !paras[0].is_page_furniture,
        "PageHeader furniture must be cleared when include_headers=true"
    );
}

#[test]
fn test_include_footers_clears_page_footer_furniture() {
    let mut paras = vec![furniture_para_with_class(LayoutHintClass::PageFooter)];
    un_mark_layout_furniture_per_config(&mut paras, false, true, false);
    assert!(
        !paras[0].is_page_furniture,
        "PageFooter furniture must be cleared when include_footers=true"
    );
}

#[test]
fn test_include_headers_false_preserves_page_header_furniture() {
    let mut paras = vec![furniture_para_with_class(LayoutHintClass::PageHeader)];
    un_mark_layout_furniture_per_config(&mut paras, false, false, false);
    assert!(
        paras[0].is_page_furniture,
        "PageHeader furniture must remain when include_headers=false"
    );
}

#[test]
fn test_include_headers_does_not_clear_page_footer_furniture() {
    let mut paras = vec![furniture_para_with_class(LayoutHintClass::PageFooter)];
    un_mark_layout_furniture_per_config(&mut paras, true, false, false);
    assert!(
        paras[0].is_page_furniture,
        "PageFooter furniture must remain when only include_headers=true"
    );
}

#[test]
fn test_include_headers_does_not_clear_non_layout_furniture() {
    let mut para = para(vec![line(vec![seg("repeating", 0.0, 80.0)])]);
    para.is_page_furniture = true;
    para.layout_class = None;
    let mut paras = vec![para];
    un_mark_layout_furniture_per_config(&mut paras, true, true, false);
    assert!(
        paras[0].is_page_furniture,
        "Heuristic furniture (no layout_class) must not be cleared"
    );
}

#[test]
fn test_un_mark_is_noop_when_both_flags_false() {
    let mut paras = vec![
        furniture_para_with_class(LayoutHintClass::PageHeader),
        furniture_para_with_class(LayoutHintClass::PageFooter),
    ];
    un_mark_layout_furniture_per_config(&mut paras, false, false, false);
    assert!(paras[0].is_page_furniture);
    assert!(paras[1].is_page_furniture);
}

#[test]
fn should_clear_footnote_furniture_when_include_footnotes_is_true() {
    let mut paras = vec![furniture_para_with_class(LayoutHintClass::Footnote)];
    un_mark_layout_furniture_per_config(&mut paras, false, false, true);
    assert!(
        !paras[0].is_page_furniture,
        "Footnote furniture must be cleared when include_footnotes=true"
    );
}

#[test]
fn should_preserve_footnote_furniture_when_include_footnotes_is_false() {
    let mut paras = vec![furniture_para_with_class(LayoutHintClass::Footnote)];
    un_mark_layout_furniture_per_config(&mut paras, true, true, false);
    assert!(
        paras[0].is_page_furniture,
        "Footnote furniture must remain when include_footnotes=false, even if header/footer flags are true"
    );
}

#[test]
fn should_drop_footnote_body_when_recovery_knob_is_off_and_survive_when_on() {
    // Regression test for GH#61: a footnote body classified `Footnote` by the
    // layout model that is (for whatever reason) already marked page furniture
    // must be recoverable via `include_footnotes`, exactly like header/footer
    // furniture is recoverable via `include_headers` / `include_footers`.
    //
    // A second, substantive body paragraph is included alongside the footnote so
    // `retain_page_furniture_safely`'s "don't empty the page" safety valve does not
    // mask the effect of `include_footnotes` under test.
    let body_text = "A".repeat(200);
    let body = {
        let mut p = para(vec![line(vec![seg(&body_text, 0.0, 400.0)])]);
        p.text = body_text.clone();
        p.word_count = 1;
        p
    };
    let footnote_body = furniture_para_with_class(LayoutHintClass::Footnote);

    let mut off = vec![body.clone(), footnote_body.clone()];
    un_mark_layout_furniture_per_config(&mut off, true, true, false);
    retain_page_furniture_safely(&mut off);
    assert_eq!(
        off.len(),
        1,
        "footnote body must be dropped when include_footnotes=false"
    );

    let mut on = vec![body, footnote_body];
    un_mark_layout_furniture_per_config(&mut on, false, false, true);
    retain_page_furniture_safely(&mut on);
    assert_eq!(on.len(), 2, "footnote body must survive when include_footnotes=true");
    assert!(!on[1].is_page_furniture);
}

#[test]
fn should_preserve_consecutive_body_paragraphs_at_distinct_positions() {
    let text = "A legitimate repeated body paragraph appears at this page position.";
    let paragraphs = (0..8)
        .map(|index| dedup_paragraph_at(text, 600.0 - index as f32 * 40.0))
        .collect::<Vec<_>>();
    let expected_bounds = paragraphs
        .iter()
        .map(|paragraph| paragraph.block_bbox)
        .collect::<Vec<_>>();
    let mut pages = vec![paragraphs];

    deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());

    assert_eq!(
        pages[0].iter().map(paragraph_text_raw).collect::<Vec<_>>(),
        vec![text; 8]
    );
    assert_eq!(
        pages[0]
            .iter()
            .map(|paragraph| paragraph.block_bbox)
            .collect::<Vec<_>>(),
        expected_bounds
    );
}

#[test]
fn should_preserve_eight_distinct_body_paragraphs_through_native_structure() {
    let text = "The same body paragraph must remain visible at each separate location.";
    let segments = (0..8)
        .map(|index| {
            let mut segment = seg(text, 72.0, 328.0);
            segment.y = 600.0 - index as f32 * 40.0;
            segment.baseline_y = segment.y;
            segment
        })
        .collect();
    let document = extract_document_structure_from_segments(
        vec![segments],
        SegmentStructureConfig {
            k_clusters: 4,
            tables: &[],
            outline_entries: &[],
            strip_repeating_text: true,
            include_headers: true,
            include_footers: true,
            include_footnotes: true,
            include_watermarks: true,
            used_structure_tree: false,
            ocr_text: false,
            image_positions: &[],
            images: None,
            inject_placeholders: false,
            layout_hints: None,
            allow_single_column: true,
            cancel_token: None,
            #[cfg(feature = "layout-detection")]
            layout_images: None,
            #[cfg(feature = "layout-detection")]
            layout_results: None,
            #[cfg(feature = "layout-detection")]
            table_model: crate::core::config::layout::TableModel::Disabled,
            #[cfg(feature = "layout-detection")]
            table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
            #[cfg(feature = "layout-detection")]
            acceleration: None,
            #[cfg(feature = "layout-detection")]
            session_thread_budget: 0,
            #[cfg(feature = "layout-detection")]
            split_at_formula_regions: false,
        },
    )
    .expect("native structure extraction succeeds");
    assert_eq!(
        document.elements.iter().filter(|element| element.text == text).count(),
        8
    );
}

#[test]
fn should_preserve_protected_consecutive_paragraphs_at_coincident_positions() {
    let text = "Identical visible words must retain their semantic roles.";
    for role in 0..6 {
        let mut protected = dedup_paragraph_at(text, 600.0);
        match role {
            0 => protected.heading_level = Some(2),
            1 => protected.is_list_item = true,
            2 => protected.is_code_block = true,
            3 => protected.is_formula = true,
            4 => protected.caption_for = Some(0),
            _ => protected.is_page_furniture = true,
        }
        let body = dedup_paragraph_at(text, 600.0);
        for pair in [
            vec![body.clone(), protected.clone()],
            vec![protected.clone(), body.clone()],
        ] {
            let mut pages = vec![pair];
            deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());
            assert_eq!(
                pages[0].iter().map(paragraph_text_raw).collect::<Vec<_>>(),
                [text, text]
            );
        }
    }
}

#[test]
fn should_preserve_consecutive_paragraphs_without_valid_geometry() {
    let text = "Repeated words without positions are not rendering artifacts.";
    let bounds = [
        None,
        Some((72.0, 600.0, 72.0, 612.0)),
        Some((72.0, 600.0, 400.0, 600.0)),
        Some((400.0, 600.0, 72.0, 612.0)),
        Some((72.0, f32::NAN, 400.0, 612.0)),
        Some((72.0, 600.0, f32::INFINITY, 612.0)),
    ];
    for bbox in bounds {
        let mut paragraph = dedup_paragraph_at(text, 600.0);
        paragraph.text = text.to_string();
        paragraph.lines.clear();
        paragraph.block_bbox = bbox;
        let mut pages = vec![vec![paragraph.clone(), paragraph]];
        deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());
        assert_eq!(
            pages[0].iter().map(paragraph_text_raw).collect::<Vec<_>>(),
            [text, text]
        );
    }
}

#[test]
fn should_preserve_consecutive_paragraphs_with_unreliable_segment_geometry() {
    let text = "Partly unknown positions cannot prove coincident rendering.";
    for invalid_field in 0..8 {
        let valid = seg(text, 72.0, 328.0);
        let mut invalid = valid.clone();
        match invalid_field {
            0 => invalid.x = f32::NAN,
            1 => invalid.y = f32::NAN,
            2 => invalid.baseline_y = f32::NAN,
            3 => invalid.width = f32::INFINITY,
            4 => invalid.height = f32::NAN,
            5 => invalid.width = 0.0,
            6 => invalid.height = 0.0,
            _ => invalid.width = -1.0,
        }
        let mut paragraph = para(vec![line(vec![valid, invalid])]);
        paragraph.text = text.to_string();
        let mut pages = vec![vec![paragraph.clone(), paragraph]];
        deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());
        assert_eq!(
            pages[0].iter().map(paragraph_text_raw).collect::<Vec<_>>(),
            [text, text]
        );
    }
}

#[test]
fn should_preserve_consecutive_paragraphs_that_differ_in_case() {
    let texts = [
        "The Same Words Have Different Case",
        "the same words have different case",
    ];
    let mut pages = vec![texts.iter().map(|text| dedup_paragraph_at(text, 600.0)).collect()];
    deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());
    assert_eq!(pages[0].iter().map(paragraph_text_raw).collect::<Vec<_>>(), texts);
}

#[test]
fn test_deduplicate_paragraphs_removes_consecutive_duplicates() {
    let p1 = para(vec![line(vec![full_line_seg("Brand loses market share")])]);
    let p2 = para(vec![line(vec![full_line_seg("Brand loses market share")])]);
    let p3 = para(vec![line(vec![full_line_seg("Different content here")])]);
    let mut pages = vec![vec![p1, p2, p3]];
    deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());
    assert_eq!(pages[0].len(), 2, "consecutive duplicate should be removed");
}

#[test]
fn test_deduplicate_paragraphs_removes_non_consecutive_body_duplicates_backed_by_a_table() {
    let p1 = para(vec![line(vec![full_line_seg("Brand loses market share in volume")])]);
    let p2 = para(vec![line(vec![full_line_seg("Some intervening paragraph")])]);
    let p3 = para(vec![line(vec![full_line_seg("Brand loses market share in volume")])]);
    let mut pages = vec![vec![p1, p2, p3]];
    let tables = table_coverage_with_text(0, "Brand loses market share in volume");
    deduplicate_paragraphs(&mut pages, &tables);
    assert_eq!(
        pages[0].len(),
        2,
        "a non-consecutive body duplicate that a detected table also carries should be removed"
    );
}

#[test]
fn should_keep_a_copy_outside_the_table_when_the_first_copy_lies_in_its_box() {
    // The copy in the table's box is the one assembly drops: it must not stand for the others.
    let text = "billion tuples / second";
    let at = |bbox: (f32, f32, f32, f32)| {
        let mut paragraph = para(vec![line(vec![full_line_seg(text)])]);
        paragraph.block_bbox = Some(bbox);
        paragraph
    };
    let mut pages = vec![vec![
        at((0.1, 0.1, 0.9, 0.9)),
        at((50.0, 50.0, 90.0, 60.0)),
        at((50.0, 80.0, 90.0, 90.0)),
    ]];
    deduplicate_paragraphs(&mut pages, &table_coverage_with_text(0, text));

    let boxes: Vec<_> = pages[0].iter().map(|paragraph| paragraph.block_bbox).collect();
    assert_eq!(
        boxes,
        [Some((0.1, 0.1, 0.9, 0.9)), Some((50.0, 50.0, 90.0, 60.0))],
        "one copy outside the box is kept for the one in it"
    );
}

#[test]
fn test_deduplicate_paragraphs_preserves_non_consecutive_body_duplicates_without_a_table() {
    // GH#1623: the same-page pass must never remove a repeated body
    // paragraph unless a detected table carries the text too.
    let p1 = para(vec![line(vec![full_line_seg("Brand loses market share in volume")])]);
    let p2 = para(vec![line(vec![full_line_seg("Some intervening paragraph")])]);
    let p3 = para(vec![line(vec![full_line_seg("Brand loses market share in volume")])]);
    let mut pages = vec![vec![p1, p2, p3]];
    deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());
    assert_eq!(
        pages[0].len(),
        3,
        "a non-consecutive body duplicate with no matching table must be preserved"
    );
}

#[test]
fn test_deduplicate_paragraphs_preserves_non_consecutive_headings() {
    let mut h = para(vec![line(vec![full_line_seg("Brand loses market share in volume")])]);
    h.heading_level = Some(2);
    let filler = para(vec![line(vec![full_line_seg("Some other content between them")])]);
    let mut h2 = para(vec![line(vec![full_line_seg("Brand loses market share in volume")])]);
    h2.heading_level = Some(2);
    let mut pages = vec![vec![h, filler, h2]];
    let tables = table_coverage_with_text(0, "Brand loses market share in volume");
    deduplicate_paragraphs(&mut pages, &tables);
    assert_eq!(
        pages[0].len(),
        3,
        "non-consecutive heading duplicates must be preserved"
    );
}

#[test]
fn should_preserve_body_paragraph_matching_earlier_title_in_different_case() {
    // Regression test for GH#1623: on pdf/pdfa_045.pdf page 1, a bold body
    // clause repeats the words of an earlier title line in a different
    // case, with unrelated content between them on the page (so only the
    // non-consecutive pass, not the consecutive-artifact pass, is in
    // play). That pass compared lowercased text with no check that
    // either copy was table content, so the body clause was silently
    // deleted. Backing the page with a table whose cells carry the same
    // words proves the fix is the case-sensitive comparison, not merely
    // the absence of table data.
    let title = para(vec![line(vec![full_line_seg(
        "The Penguin History Of Britain The Struggle For Mastery",
    )])]);
    let filler = para(vec![line(vec![full_line_seg(
        "Recognizing the habit ways to get this ebook",
    )])]);
    let body = para(vec![line(vec![full_line_seg(
        "the penguin history of britain the struggle for mastery",
    )])]);
    let mut pages = vec![vec![title, filler, body]];
    let tables = table_coverage_with_text(0, "The Penguin History Of Britain The Struggle For Mastery");
    deduplicate_paragraphs(&mut pages, &tables);
    assert_eq!(
        pages[0].len(),
        3,
        "a body paragraph must survive matching an earlier title that differs only in case"
    );
}

#[test]
fn consecutive_spatial_footnotes_merge_into_one_paragraph() {
    let pairs = [
        ("1", "2021 estimate", 101.0221, 97.2274),
        ("2", "2020 estimate", 89.5231, 85.7284),
        ("3", "2020 estimate", 78.024, 74.2294),
    ];
    let mut paragraphs = Vec::new();
    for (marker, body, marker_bottom, body_bottom) in pairs {
        paragraphs.push(positioned_footnote_paragraph(
            marker,
            (72.0, marker_bottom, 75.3369, marker_bottom + 6.0),
            6.0,
            true,
        ));
        paragraphs.push(positioned_footnote_paragraph(
            body,
            (78.1142, body_bottom, 140.9093, body_bottom + 10.0),
            10.0,
            false,
        ));
    }

    merge_spatial_footnote_markers(&mut paragraphs);
    retain_page_furniture_safely(&mut paragraphs);
    let mut pages = vec![paragraphs];
    deduplicate_paragraphs(&mut pages, &ahash::AHashMap::new());

    assert_eq!(
        pages[0].iter().map(paragraph_text_raw).collect::<Vec<_>>(),
        ["1 2021 estimate 2 2020 estimate 3 2020 estimate"]
    );
    assert_eq!(pages[0][0].lines.len(), 6);
    assert_eq!(pages[0][0].block_bbox, Some((72.0, 74.2294, 140.9093, 107.2274)));
}

#[test]
fn spatial_footnote_run_rejects_sequence_gap_path_and_style_changes() {
    let regular_bottoms = [97.2274, 85.7284, 74.2294];

    let mut nonsequential = positioned_numeric_footnote_run([1, 3, 4], regular_bottoms, [10.0, 10.0, 10.0]);
    merge_spatial_footnote_markers(&mut nonsequential);
    assert_eq!(nonsequential.len(), 3);

    let mut large_gap = positioned_numeric_footnote_run([1, 2, 3], [97.2274, 80.0, 68.5], [10.0, 10.0, 10.0]);
    merge_spatial_footnote_markers(&mut large_gap);
    assert_eq!(large_gap.len(), 3);

    let mut mismatched_path = positioned_numeric_footnote_run([1, 2, 3], regular_bottoms, [10.0, 10.0, 10.0]);
    let other_path = super::super::super::types::LayoutRegionPath {
        root: super::super::super::types::LayoutRegionTag {
            id: 1,
            class_name: Some(super::super::super::types::LayoutHintClass::Footnote),
        },
        child: None,
    };
    mismatched_path[2].layout_region_path = Some(other_path);
    mismatched_path[3].layout_region_path = Some(other_path);
    merge_spatial_footnote_markers(&mut mismatched_path);
    assert_eq!(mismatched_path.len(), 3);

    let mut style_change = positioned_numeric_footnote_run([1, 2, 3], regular_bottoms, [10.0, 12.0, 10.0]);
    merge_spatial_footnote_markers(&mut style_change);
    assert_eq!(style_change.len(), 3);
}

#[test]
fn spatial_footnote_run_rejects_overflowing_marker_sequence() {
    let make_paragraph = |marker: &str, body_bottom: f32| {
        let marker = positioned_footnote_paragraph(
            marker,
            (72.0, body_bottom + 3.7947, 75.3369, body_bottom + 9.7947),
            6.0,
            false,
        );
        let body = positioned_footnote_paragraph(
            "estimate",
            (78.1142, body_bottom, 140.9093, body_bottom + 10.0),
            10.0,
            false,
        );
        let mut paragraph = para(vec![marker.lines[0].clone(), body.lines[0].clone()]);
        paragraph.dominant_font_size = 10.0;
        paragraph.block_bbox = Some((72.0, body_bottom, 140.9093, body_bottom + 10.0));
        paragraph
    };
    let upper = make_paragraph(&u32::MAX.to_string(), 97.2274);
    let lower = make_paragraph("0", 85.7284);

    assert!(!spatial_footnotes_are_adjacent(&upper, &lower));
}

#[test]
fn spatial_footnote_run_requires_marker_pair_provenance() {
    let paragraphs = positioned_numeric_footnote_run([1, 2, 3], [97.2274, 85.7284, 74.2294], [10.0; 3]);
    let mut preexisting = paragraphs
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let mut paragraph = pair.to_vec();
            merge_spatial_footnote_markers(&mut paragraph);
            paragraph.pop().expect("marker and body merge")
        })
        .collect::<Vec<_>>();

    merge_spatial_footnote_markers(&mut preexisting);

    assert_eq!(preexisting.len(), 3);
    assert_eq!(
        preexisting.iter().map(paragraph_text_raw).collect::<Vec<_>>(),
        ["1 estimate", "2 estimate", "3 estimate"]
    );
}

#[test]
fn spatial_footnote_run_keeps_regular_prefix_before_irregular_fourth() {
    let mut paragraphs = positioned_numeric_footnote_run([1, 2, 3, 4], [97.2274, 85.7284, 74.2294, 59.5], [10.0; 4]);

    merge_spatial_footnote_markers(&mut paragraphs);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(
        paragraphs.iter().map(paragraph_text_raw).collect::<Vec<_>>(),
        ["1 estimate 2 estimate 3 estimate", "4 estimate"]
    );
}

#[test]
fn spatial_footnote_merge_rejects_page_numbers_and_list_markers() {
    let page_number = positioned_footnote_paragraph("1", (300.0, 20.0, 303.0, 26.0), 6.0, true);
    let distant_body = positioned_footnote_paragraph("Following paragraph", (72.0, 40.0, 180.0, 50.0), 10.0, false);
    let list_number = positioned_footnote_paragraph("2", (72.0, 80.0, 75.0, 90.0), 10.0, true);
    let list_body = positioned_footnote_paragraph("List body", (78.0, 80.0, 130.0, 90.0), 10.0, false);
    let small_list_number = positioned_footnote_paragraph("3", (72.0, 60.0, 75.0, 66.0), 6.0, true);
    let aligned_list_body = positioned_footnote_paragraph("Small list body", (78.0, 60.0, 150.0, 70.0), 10.0, false);
    let mut paragraphs = vec![
        page_number,
        distant_body,
        list_number,
        list_body,
        small_list_number,
        aligned_list_body,
    ];

    merge_spatial_footnote_markers(&mut paragraphs);

    assert_eq!(paragraphs.len(), 6);
    assert_eq!(
        paragraphs.iter().map(paragraph_text_raw).collect::<Vec<_>>(),
        ["1", "Following paragraph", "2", "List body", "3", "Small list body"]
    );
}

#[test]
fn spatial_footnote_merge_requires_compatible_geometry_and_layout_path() {
    let marker = positioned_footnote_paragraph("12", (72.0, 100.0, 76.0, 106.0), 6.0, true);
    let large_gap_body = positioned_footnote_paragraph("Large gap", (90.0, 96.0, 140.0, 106.0), 10.0, false);
    let weak_overlap_body = positioned_footnote_paragraph("Weak overlap", (78.0, 104.0, 140.0, 114.0), 10.0, false);
    let mut mismatched_path_body =
        positioned_footnote_paragraph("Other region", (78.0, 96.0, 140.0, 106.0), 10.0, false);
    mismatched_path_body.layout_region_path = Some(super::super::super::types::LayoutRegionPath {
        root: super::super::super::types::LayoutRegionTag {
            id: 1,
            class_name: Some(super::super::super::types::LayoutHintClass::Footnote),
        },
        child: None,
    });

    for body in [large_gap_body, weak_overlap_body, mismatched_path_body] {
        let mut paragraphs = vec![marker.clone(), body];
        merge_spatial_footnote_markers(&mut paragraphs);
        assert_eq!(paragraphs.len(), 2);
    }
}

#[test]
fn spatial_footnote_merge_accepts_conventional_symbol_marker() {
    let marker = positioned_footnote_paragraph("†", (72.0, 100.0, 75.0, 106.0), 6.0, true);
    let body = positioned_footnote_paragraph("Source note", (78.0, 96.0, 140.0, 106.0), 10.0, false);
    let mut paragraphs = vec![marker, body];

    merge_spatial_footnote_markers(&mut paragraphs);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraph_text_raw(&paragraphs[0]), "† Source note");
}

/// Verify that the index offset formula used for image mapping is correct.
#[test]
fn test_image_index_offset_mapping() {
    let indices: Vec<usize> = vec![50, 52, 54];
    let indices_set: ahash::AHashSet<usize> = indices.iter().copied().collect();
    let first_idx_on_page = indices.iter().copied().min().unwrap_or(0);

    let mut matched: Vec<usize> = Vec::new();
    for current_image in 0..5usize {
        let global_idx = first_idx_on_page + current_image;
        if indices_set.contains(&global_idx) {
            matched.push(global_idx);
        }
    }

    assert_eq!(
        matched,
        vec![50, 52, 54],
        "offset formula must yield exactly the requested global indices"
    );

    assert!(
        !indices_set.contains(&49usize),
        "index 49 is before the page range and must not match"
    );

    assert!(
        !indices_set.contains(&55usize),
        "index 55 was not requested and must not match"
    );
}

#[test]
fn test_order_segments_in_reading_frames_repairs_scrambled_rotated_table() {
    let segments = vec![
        rotated_seg("B2", 200.0, 130.0, 10.0, 90.0),
        rotated_seg("A2", 100.0, 130.0, 10.0, 90.0),
        rotated_seg("B1", 200.0, 100.0, 10.0, 90.0),
        rotated_seg("A1", 100.0, 100.0, 10.0, 90.0),
    ];

    let ordered = order_segments_in_reading_frames(segments);
    let text = ordered.iter().map(|segment| segment.text.as_str()).collect::<Vec<_>>();
    assert_eq!(text, ["A1", "A2", "B1", "B2"]);
}

#[test]
fn test_order_segments_in_reading_frames_leaves_upright_order_byte_identical() {
    let segments = vec![
        rotated_seg("second", 200.0, 100.0, 10.0, 0.0),
        rotated_seg("first", 100.0, 100.0, 10.0, 0.0),
    ];

    let ordered = order_segments_in_reading_frames(segments);
    let text = ordered.iter().map(|segment| segment.text.as_str()).collect::<Vec<_>>();
    assert_eq!(text, ["second", "first"]);
}

#[test]
fn test_blocks_to_paragraphs_separates_rotated_body_from_upright_footer() {
    let segments = vec![
        rotated_seg("Engine", 100.0, 100.0, 20.0, 90.0),
        rotated_seg("oil", 100.0, 125.0, 10.0, 90.0),
        rotated_seg("264", 280.0, 20.0, 15.0, 0.0),
    ];

    let paragraphs = blocks_to_paragraphs(order_segments_in_reading_frames(segments), &[], &[]);
    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraphs[0].text, "Engine oil");
    assert_eq!(paragraphs[1].text, "264");
}

#[test]
fn visual_line_texts_gives_every_segment_the_text_of_its_whole_line() {
    let segments = vec![
        inline_seg("3.1.7", 50.0, 700.0, true),
        inline_seg(" Innovatie ", 90.0, 700.0, true),
        inline_seg("  ", 200.0, 700.0, true),
        inline_seg("Body text", 50.0, 680.0, false),
    ];

    let texts = visual_line_texts(&segments);

    for index in 0..3 {
        assert_eq!(texts.of_segment(index), "3.1.7 Innovatie", "segment {index}");
    }
    assert_eq!(texts.of_segment(3), "Body text");
}

#[test]
fn assign_ascii_lowercase_replaces_the_previous_contents() {
    let mut buffer = String::from("a longer earlier word");
    for text in ["Relief", "CAFÉ", "", "ǅ-Mixed"] {
        assign_ascii_lowercase(&mut buffer, text);
        assert_eq!(buffer, text.to_ascii_lowercase(), "{text:?}");
    }
}

#[test]
fn trim_owned_matches_str_trim() {
    for text in [
        "plain",
        "  leading",
        "trailing \n",
        "\u{a0}\t both sides \u{2003}\n",
        "inner  spaces\nand lines",
        " \n\t",
        "",
    ] {
        assert_eq!(trim_owned(text.to_string()), text.trim(), "{text:?}");
    }
}

#[test]
fn test_compute_paragraph_gap_ys_detects_blank_line_gap() {
    let segments = vec![
        seg_at("line one", 10.0, 700.0, 12.0, false),
        seg_at("line two", 10.0, 684.0, 12.0, false),
        seg_at("new paragraph", 10.0, 644.0, 12.0, false),
    ];
    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the blank-line jump is a paragraph gap");
    assert!(
        gaps[0] > 656.0 && gaps[0] < 684.0,
        "gap midpoint between the paragraphs, got {}",
        gaps[0]
    );
}

#[test]
fn test_compute_paragraph_gap_ys_uses_rotated_cross_axis() {
    let segments = vec![
        rotated_seg("line one", 100.0, 100.0, 20.0, 90.0),
        rotated_seg("line two", 116.0, 100.0, 20.0, 90.0),
        rotated_seg("new paragraph", 156.0, 100.0, 20.0, 90.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1);
    assert!((gaps[0] + 131.0).abs() < 1e-3, "unexpected rotated-frame gap: {gaps:?}");
}

#[test]
fn test_compute_paragraph_gap_ys_ignores_same_line_runs_and_tight_lines() {
    let segments = vec![
        seg_at("run a", 10.0, 700.0, 12.0, false),
        seg_at("run b", 80.0, 700.0, 12.0, false),
        seg_at("next line", 10.0, 685.0, 12.0, false),
    ];
    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

#[test]
fn test_compute_paragraph_gap_ys_immune_to_column_major_stream_order() {
    let segments = vec![
        seg_at("A top", 10.0, 700.0, 12.0, false),
        seg_at("A mid", 10.0, 685.0, 12.0, false),
        seg_at("A bot", 10.0, 670.0, 12.0, false),
        seg_at("B top", 300.0, 700.0, 12.0, false),
        seg_at("B mid", 300.0, 685.0, 12.0, false),
        seg_at("B bot", 300.0, 670.0, 12.0, false),
    ];
    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

#[test]
fn compute_paragraph_gap_ys_breaks_on_space_after_below_half_the_leading() {
    let gaps = compute_paragraph_gap_ys(&libreoffice_text_body_segments());

    assert_eq!(
        gaps.len(),
        2,
        "one gap per 23.1pt paragraph advance, none at the 16.1pt pitch: {gaps:?}"
    );
    assert!(
        gaps[0] > 650.589 && gaps[0] < 661.689,
        "first gap below the wrapped paragraph: {gaps:?}"
    );
    assert!(
        gaps[1] > 627.489 && gaps[1] < 638.589,
        "second gap between the one-line paragraphs: {gaps:?}"
    );
}

#[test]
fn compute_paragraph_gap_ys_keeps_a_line_pushed_less_than_half_a_line_height() {
    let segments = vec![
        seg_at("first line", 56.8, 700.0, 12.0, false),
        seg_at("second line", 56.8, 683.9, 12.0, false),
        seg_at("third line, set a little lower", 56.8, 662.4, 12.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

/// gutenberg-36670-p41's shape: one advance about 0.55 line heights above the 13.55pt
/// pitch, which no other advance on the page repeats.
#[test]
fn compute_paragraph_gap_ys_ignores_a_one_off_advance_above_the_leading() {
    let segments = vec![
        seg_at("first line", 26.6, 700.0, 10.9, false),
        seg_at("second line", 26.6, 686.45, 10.9, false),
        seg_at("third line", 26.6, 672.9, 10.9, false),
        seg_at("set a little lower", 26.6, 653.37, 10.9, false),
        seg_at("fifth line", 26.6, 639.82, 10.9, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

/// ntrs-20040081236-p3's shape: an 18pt title wrapped at its own 21.6pt leading above
/// 12pt body text at 14.4pt.
#[test]
fn compute_paragraph_gap_ys_keeps_a_title_wrapped_at_its_own_leading() {
    let segments = vec![
        seg_at(
            "Aerodynamic Characteristics of SC1095 and SC1094",
            72.0,
            598.44,
            18.0,
            false,
        ),
        seg_at("R8 Airfoils", 72.0, 576.84, 18.0, false),
        seg_at("body one", 72.0, 534.84, 12.0, false),
        seg_at("body two", 72.0, 520.44, 12.0, false),
        seg_at("body three", 72.0, 506.04, 12.0, false),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the title-to-body gap: {gaps:?}");
    assert!(gaps[0] > 546.84 && gaps[0] < 576.84, "gap below the title: {gaps:?}");
}

#[test]
fn compute_paragraph_gap_ys_keeps_a_block_at_its_own_loose_pitch_together() {
    let gaps = compute_paragraph_gap_ys(&tight_paragraph_then_loose_block_segments());

    assert_eq!(gaps.len(), 1, "only the space after the tight paragraph: {gaps:?}");
    assert!(
        gaps[0] > 665.0 && gaps[0] < 688.0,
        "gap above the loose block: {gaps:?}"
    );
}

#[test]
fn a_block_at_its_own_loose_pitch_is_one_paragraph() {
    let segments = tight_paragraph_then_loose_block_segments();
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(segments, &[(10.0, None)], &gap_ys, &TextRepairWitnesses::default());

    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(
        texts[1].starts_with("Waiting times") && texts[1].ends_with("public web site."),
        "{texts:?}"
    );
}

/// GH#3906's real page: lines broken inside one paragraph at the 16.1pt pitch, then three
/// one-line paragraphs, each 23.1pt below the last. Three loose advances in a row are still
/// space-after, not a block's own pitch.
#[test]
fn compute_paragraph_gap_ys_breaks_three_one_line_paragraphs_in_a_row() {
    let segments = vec![
        seg_at("Telefon 01234 567-0", 56.8, 700.0, 12.0, false),
        seg_at("Fax 01234 567-99", 56.8, 683.9, 12.0, false),
        seg_at("Zimmer 104", 56.8, 667.8, 12.0, false),
        seg_at("Besuche können online vereinbart werden.", 56.8, 644.7, 12.0, false),
        seg_at(
            "Bitte bringen Sie einen gültigen Ausweis mit.",
            56.8,
            621.6,
            12.0,
            false,
        ),
        seg_at("Wartezeiten sind am Montag am längsten.", 56.8, 598.5, 12.0, false),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 3, "one gap per 23.1pt advance: {gaps:?}");
}

/// GH#3906's page with an ordinary two-line paragraph below the one-line paragraphs: the
/// advance into that paragraph leaves the run of 23.1pt advances for the 16.1pt pitch, so
/// it is space-after, and the run is too short to be a block of its own.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_paragraphs_above_a_tight_paragraph() {
    let segments = vec![
        seg_at("Telefon 01234 567-0", 56.8, 700.0, 12.0, false),
        seg_at("Fax 01234 567-99", 56.8, 683.9, 12.0, false),
        seg_at("Zimmer 104", 56.8, 667.8, 12.0, false),
        seg_at("Besuche können online vereinbart werden.", 56.8, 644.7, 12.0, false),
        seg_at(
            "Bitte bringen Sie einen gültigen Ausweis mit.",
            56.8,
            621.6,
            12.0,
            false,
        ),
        seg_at("Wartezeiten sind am Montag am längsten.", 56.8, 598.5, 12.0, false),
        seg_at("Das Bürgerbüro liegt im Erdgeschoss", 56.8, 575.4, 12.0, false),
        seg_at("des Rathauses.", 56.8, 559.3, 12.0, false),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 4, "one gap per 23.1pt advance: {gaps:?}");
}

/// The same one-line paragraphs at the top of a page, with no tighter paragraph above them.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_paragraphs_at_the_top_of_a_page() {
    let segments = vec![
        seg_at("Besuche können online vereinbart werden.", 56.8, 700.0, 12.0, false),
        seg_at(
            "Bitte bringen Sie einen gültigen Ausweis mit.",
            56.8,
            676.9,
            12.0,
            false,
        ),
        seg_at("Wartezeiten sind am Montag am längsten.", 56.8, 653.8, 12.0, false),
        seg_at("Das Bürgerbüro liegt im Erdgeschoss", 56.8, 630.7, 12.0, false),
        seg_at("des Rathauses.", 56.8, 614.6, 12.0, false),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 3, "one gap per 23.1pt advance: {gaps:?}");
}

/// Five one-line paragraphs with space-after below a wrapped paragraph, as in a list of
/// opening hours. Their lines end well short of the column the paragraph above fills, before
/// words that would have fit, so the run of 23.1pt advances is space-after, not the pitch of
/// one block.
#[test]
fn compute_paragraph_gap_ys_breaks_a_run_of_short_one_line_paragraphs() {
    let short = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 12.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        seg_at("holidays at the end of the year:", 56.8, 683.9, 12.0, false),
        short("Monday 8 to 12", 660.8, 90.0),
        short("Tuesday 8 to 12 and 14 to 18", 637.7, 120.0),
        short("Wednesday 8 to 12", 614.6, 105.0),
        short("Thursday 14 to 18", 591.5, 100.0),
        short("Friday 8 to 11", 568.4, 85.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// GH#3943's g09 page as the generator sets it: whole sentences at a 23pt pitch that end up to
/// 35.5pt past the paragraph above, the only other lines of their column. Each still fills that
/// column, so the block is one paragraph.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_of_sentences_past_the_column_edge_together() {
    let segments = vec![
        measured(
            "The office opens at eight in the morning and closes at noon on",
            720.0,
            276.3,
        ),
        measured(
            "weekdays. Visitors bring a valid identity card and the letter",
            704.0,
            257.3,
        ),
        measured("they received by post.", 688.0, 97.3),
        measured(
            "Waiting times are longest on Monday, so a later day is usually quicker.",
            665.0,
            311.8,
        ),
        measured(
            "Appointments can be booked online, by phone, or at the front desk.",
            642.0,
            297.4,
        ),
        measured(
            "Parking is free for the first hour and costs a small fee after that.",
            619.0,
            278.5,
        ),
        measured(
            "Forms are available in the entrance hall and on the public web site.",
            596.0,
            296.2,
        ),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the space after the tight paragraph: {gaps:?}");
}

/// GH#3943's block with one sentence ending 33pt short of the column edge, before a next word
/// (24.3pt with its space) that would have fit: most lines fill, so the block stays one
/// paragraph.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_with_one_short_line_together() {
    let segments = vec![
        measured(
            "The office opens at eight in the morning and closes at noon on",
            720.0,
            276.3,
        ),
        measured(
            "weekdays. Visitors bring a valid identity card and the letter",
            704.0,
            257.3,
        ),
        measured("they received by post.", 688.0, 97.3),
        measured(
            "Waiting times are longest on Monday, so a later day is quicker.",
            665.0,
            274.0,
        ),
        measured("Appointments can be booked online or by phone.", 642.0, 243.3),
        measured(
            "Forms are available in the entrance hall and on the web site.",
            619.0,
            266.0,
        ),
        measured(
            "Parking is free for the first hour and costs a small fee after.",
            596.0,
            270.0,
        ),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the space after the tight paragraph: {gaps:?}");
}

/// GH#3943's block below a ragged paragraph whose two wrapped lines end 26.3pt apart, more
/// than two font sizes, the shorter one before a long word: neither confirms the other, so
/// there is no edge and the block breaks at each space-after advance, as on main. The accepted
/// cost of confirming an edge only with lines ending near it.
#[test]
fn compute_paragraph_gap_ys_breaks_a_block_below_wrapped_lines_more_than_two_ems_apart() {
    let segments = vec![
        measured(
            "The office opens at eight in the morning and closes at noon on",
            720.0,
            276.3,
        ),
        measured("weekdays. Visitors bring a valid identity card and their", 704.0, 250.0),
        measured("administrative letter received by post.", 688.0, 170.0),
        measured(
            "Waiting times are longest on Monday, so a later day is quicker.",
            665.0,
            274.0,
        ),
        measured("Appointments can be booked online or by phone.", 642.0, 243.3),
        measured(
            "Forms are available in the entrance hall and on the web site.",
            619.0,
            266.0,
        ),
        measured(
            "Parking is free for the first hour and costs a small fee after.",
            596.0,
            270.0,
        ),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 4, "one gap per 23pt advance: {gaps:?}");
}

/// A two-line 18pt title, 450pt and 200pt wide, above a narrow paragraph and a loose block:
/// the title's first line runs out of room only at its own end, so the paragraph's wrapped
/// lines set the edge and the block stays together.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_together_below_a_two_line_wide_title() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let mut segments =
        narrow_column_with_a_loose_block_below(title("Visitor information for the main office and all", 760.0, 450.0));
    segments.push(title("of its branch offices", 739.0, 200.0));

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 2, "below the title and above the loose block: {gaps:?}");
}

/// Two wrapped lines that end 100pt apart, the shorter one before a long address: the shorter
/// line ends too far short of the wider one to confirm it, and alone sets no edge of its own,
/// so one-line entries ending around it have no edge to fill.
#[test]
fn compute_paragraph_gap_ys_sets_no_edge_from_wrapped_lines_100pt_apart() {
    let segments = vec![
        sized(
            "Opening hours of the main office are listed below; for the branches",
            56.8,
            716.1,
            300.0,
        ),
        sized("see the opening hours at", 56.8, 700.0, 200.0),
        sized(
            "https://www.example.org/opening-hours/branch-offices/main-office for details.",
            56.8,
            683.9,
            300.0,
        ),
        sized("Monday from eight in the morning until twelve", 56.8, 660.8, 195.0),
        sized("Tuesday from eight in the morning until six", 56.8, 637.7, 205.0),
        sized("Wednesday from eight in the morning until noon", 56.8, 614.6, 200.0),
        sized("Thursday from two in the afternoon until six", 56.8, 591.5, 198.0),
        sized("Friday from eight in the morning until eleven", 56.8, 568.4, 196.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A paragraph whose wrapped lines end at two levels, 356.8 and about 300, the lower two
/// before long words: the edge is the widest one two lines end at, and entries ending around
/// the lower level, before words that would fit at the upper one, do not fill it.
#[test]
fn compute_paragraph_gap_ys_measures_fill_against_the_upper_of_two_wrapped_levels() {
    let segments = vec![
        sized(
            "The office opens at eight in the morning and closes at noon on all",
            56.8,
            732.2,
            300.0,
        ),
        sized(
            "weekdays. Visitors bring a valid identity card and the letter that",
            56.8,
            716.1,
            295.0,
        ),
        sized("they received from the town hall with their", 56.8, 700.0, 243.0),
        sized("administrative reference number on it and", 56.8, 683.9, 235.0),
        sized("documentation of their address.", 56.8, 667.8, 150.0),
        sized("Monday from eight in the morning until twelve noon", 56.8, 644.7, 240.0),
        sized(
            "Tuesday from eight in the morning until six at night",
            56.8,
            621.6,
            250.0,
        ),
        sized(
            "Wednesday from eight in the morning until noon only",
            56.8,
            598.5,
            245.0,
        ),
        sized("Thursday from two in the afternoon until six only", 56.8, 575.4, 248.0),
        sized("Friday from eight in the morning until eleven", 56.8, 552.3, 242.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// GH#3943's block below a two-line paragraph: the paragraph's first line is the only wrapped
/// line of the column, as a two-line note's is below GH#3906's one-line paragraphs, so there is
/// no edge and the block breaks at each space-after advance. The accepted cost of
/// `COLUMN_EDGE_MIN_WRAPPED_LINES`.
#[test]
fn compute_paragraph_gap_ys_breaks_a_loose_block_whose_only_paragraph_has_two_lines() {
    let segments = vec![
        measured(
            "weekdays. Visitors bring a valid identity card and the letter",
            704.0,
            257.3,
        ),
        measured("they received by post.", 688.0, 97.3),
        measured(
            "Waiting times are longest on Monday, so a later day is quicker.",
            665.0,
            274.0,
        ),
        measured("Appointments can be booked online or by phone.", 642.0, 243.3),
        measured(
            "Forms are available in the entrance hall and on the web site.",
            619.0,
            266.0,
        ),
        measured(
            "Parking is free for the first hour and costs a small fee after.",
            596.0,
            270.0,
        ),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 4, "one gap per 23pt advance: {gaps:?}");
}

/// One-line paragraphs at a pitch that jitters by a point around 23pt, below which a paragraph
/// at 16.1pt sits in another column. Two of the run's advances fall under the space-after
/// threshold, but the run's own lines never set the edge it fills, so the 23pt advances still
/// break.
#[test]
fn compute_paragraph_gap_ys_never_measures_fill_against_the_runs_own_lines() {
    let segments = vec![
        sized("Visits can be booked online at any time of day.", 56.8, 700.0, 200.0),
        sized("Please bring a valid identity card with you.", 56.8, 677.0, 195.0),
        sized("Waiting times are longest on Monday mornings.", 56.8, 655.0, 198.0),
        sized("The office is on the ground floor of town hall.", 56.8, 632.0, 200.0),
        sized("Parking is free for the first hour of a visit.", 56.8, 610.1, 196.0),
        sized("Forms are available in the entrance hall too.", 56.8, 587.1, 192.0),
        sized("The branch offices keep the same", 330.0, 564.1, 200.0),
        sized("opening hours as the main office", 330.0, 548.0, 200.0),
        sized("except on public holidays.", 330.0, 531.9, 150.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 4, "one gap per 23pt advance: {gaps:?}");
}

/// One-line entries above three one-line paragraphs as wide as they are, set 30pt apart: no
/// line of the column is continued by a line of its own paragraph, so none sets an edge for
/// the entries to fill, however closely the one-liners agree with each other.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_above_one_line_paragraphs_as_wide() {
    let segments = vec![
        sized("The branch offices keep the same", 330.0, 780.0, 200.0),
        sized("opening hours as the main office", 330.0, 763.9, 200.0),
        sized("except on holidays.", 330.0, 747.8, 100.0),
        sized("Monday from eight to twelve o'clock", 56.8, 724.7, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 701.6, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 678.5, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 655.4, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 632.3, 155.0),
        sized("Visits can be booked online at any time.", 56.8, 602.3, 160.0),
        sized("Bring a valid identity card with you.", 56.8, 572.3, 158.0),
        sized("Waiting times are longest on Monday.", 56.8, 542.3, 120.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 8, "one gap per 23.1pt and 30pt advance: {gaps:?}");
}

/// Five one-line entries (150-175pt) above a two-line note whose first line is 160pt wide:
/// that line is the only wrapped line of the column and does not show where it ends, so the
/// entries ending around it are not a block.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_around_a_lone_wrapped_line() {
    let segments = vec![
        sized("Monday from eight to twelve o'clock", 56.8, 700.0, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 676.9, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 653.8, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 630.7, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 607.6, 155.0),
        sized("Closed on public holidays and between", 56.8, 584.5, 160.0),
        sized("Christmas and New Year.", 56.8, 568.4, 100.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// The same entries and note below a two-line 18pt title whose first line is 450pt wide: the
/// title ends past the note's first line instead of at it, so it does not confirm that line as
/// the edge, and the entries still break.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_around_a_lone_wrapped_line_below_a_title() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information for the main office and all", 760.0, 450.0),
        title("of its branch offices", 739.0, 200.0),
        sized("Monday from eight to twelve o'clock", 56.8, 700.0, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 676.9, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 653.8, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 630.7, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 607.6, 155.0),
        sized("Closed on public holidays and between", 56.8, 584.5, 160.0),
        sized("Christmas and New Year.", 56.8, 568.4, 100.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(
        gaps.len(),
        6,
        "below the title and one gap per 23.1pt advance: {gaps:?}"
    );
}

/// The same shape at twice the width: entries 280-310pt wide around a note whose first line
/// ends at 356.8, below a title whose first line ends 40pt past it, within 15% of the column.
/// A line ending past an edge did not run out of room there, so the title does not confirm
/// the note's line as the edge, and the entries still break.
#[test]
fn compute_paragraph_gap_ys_breaks_wide_entries_around_a_lone_wrapped_line_below_a_title() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information for the main office and", 760.0, 340.0),
        title("its branch offices", 739.0, 200.0),
        sized(
            "Monday from eight in the morning until twelve noon, by appointment",
            56.8,
            700.0,
            280.0,
        ),
        sized(
            "Tuesday from eight in the morning until six in the evening, without",
            56.8,
            676.9,
            310.0,
        ),
        sized(
            "Wednesday from eight in the morning until twelve noon, by appointment",
            56.8,
            653.8,
            295.0,
        ),
        sized(
            "Thursday from two in the afternoon until six in the evening, without",
            56.8,
            630.7,
            305.0,
        ),
        sized(
            "Friday from eight in the morning until eleven, by appointment only",
            56.8,
            607.6,
            285.0,
        ),
        sized(
            "The office is closed on public holidays and between Christmas and",
            56.8,
            584.5,
            300.0,
        ),
        sized("to New Year.", 56.8, 568.4, 60.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(
        gaps.len(),
        6,
        "below the title and one gap per 23.1pt advance: {gaps:?}"
    );
}

/// A two-line 18pt title ending at 396.8 above a paragraph whose wrapped lines end at 356.8,
/// one of them before a long word that would not have fit up to the title's end either, and a
/// GH#3943 block of lines ending around 356.8. A line 40pt short of the title's end does not
/// confirm it as the edge, so the block fills the paragraph's edge and stays together.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_together_below_a_title_wider_than_its_paragraph() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information for the main office and", 760.0, 340.0),
        title("its branch offices", 739.0, 200.0),
        sized(
            "The office opens at eight in the morning and closes at noon on all",
            56.8,
            700.0,
            300.0,
        ),
        sized(
            "weekdays. Visitors bring a valid identity card and the letter with",
            56.8,
            683.9,
            300.0,
        ),
        sized("information about the opening hours.", 56.8, 667.8, 200.0),
        sized(
            "Waiting times are longest on Monday, so a later day is quicker.",
            56.8,
            644.7,
            293.2,
        ),
        sized(
            "Appointments can be booked online, by phone, or at the front desk.",
            56.8,
            621.6,
            300.0,
        ),
        sized(
            "Parking is free for the first hour and costs a small fee after it.",
            56.8,
            598.5,
            295.0,
        ),
        sized(
            "Forms are available in the entrance hall and on the public web site.",
            56.8,
            575.4,
            298.0,
        ),
        sized(
            "The branch offices keep the same hours except on public holidays.",
            56.8,
            552.3,
            296.0,
        ),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 2, "below the title and above the loose block: {gaps:?}");
}

use super::*;

#[cfg(feature = "layout-detection")]
#[test]
fn should_preserve_repeated_margin_body_text_with_deferred_model_classification_gh2304() {
    let text = "Repeated body text near the page edge";
    let pages = (0..3)
        .map(|page| {
            let mut segments = vec![seg_heuristic(text, 9.0, 760.0)];
            for row in 0..6 {
                segments.push(seg_heuristic(
                    &format!("Body paragraph on page {page} row {row} preserves the complete document content."),
                    11.0,
                    650.0 - row as f32 * 25.0,
                ));
            }
            segments
        })
        .collect::<Vec<_>>();
    let hints = vec![
        vec![LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.99,
            left: 0.0,
            bottom: 745.0,
            right: 612.0,
            top: 780.0
        }];
        3
    ];
    let document = build_document_structure(
        pages,
        SegmentStructureConfig {
            k_clusters: 3,
            tables: &[],
            outline_entries: &[],
            strip_repeating_text: true,
            include_headers: false,
            include_footers: false,
            include_footnotes: false,
            include_watermarks: false,
            used_structure_tree: false,
            ocr_text: false,
            image_positions: &[],
            images: None,
            inject_placeholders: false,
            layout_hints: Some(&hints),
            allow_single_column: true,
            cancel_token: None,
            layout_images: None,
            layout_results: None,
            table_model: crate::core::config::layout::TableModel::Disabled,
            table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
            acceleration: None,
            session_thread_budget: 1,
            split_at_formula_regions: false,
        },
        NO_TABLE_MODELS,
    )
    .unwrap();
    let retained = document
        .elements
        .iter()
        .filter(|element| element.text == text)
        .collect::<Vec<_>>();
    assert_eq!(
        retained.len(),
        3,
        "a positive model body classification must veto margin suppression"
    );
    assert!(
        retained
            .iter()
            .all(|element| element.layer == crate::types::ContentLayer::Body)
    );
}

#[cfg(feature = "layout-detection")]
#[test]
fn native_chart_legend_yields_to_real_page_layout_hints() {
    use sha2::{Digest, Sha256};

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/pdf/regression_pages/ntrs-19940027557-p18.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"));
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        "76b68c133220c3fc1cc8e2fe2c6a0187d5eae2a154dff57dd6db06c6bd11001b"
    );
    let mut native = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("verified NASA page parses");
    let (pages, used_structure_tree) = crate::pdf::native::hierarchy::extract_all_segments(
        &mut native,
        crate::pdf::native::hierarchy::ArtifactRetention::default(),
    )
    .expect("native chart segments");
    assert!(!used_structure_tree);
    assert_eq!(pages.len(), 1);

    let hint_pages = [vec![LayoutHint {
        class_name: LayoutHintClass::Text,
        confidence: 0.99,
        left: 430.0,
        bottom: 570.0,
        right: 505.0,
        top: 683.0,
    }]];
    for (hints, expect_join) in [(None, true), (Some(hint_pages.as_slice()), false)] {
        let document = build_document_structure(
            pages.clone(),
            SegmentStructureConfig {
                k_clusters: 3,
                tables: &[],
                outline_entries: &[],
                strip_repeating_text: false,
                include_headers: true,
                include_footers: true,
                include_footnotes: true,
                include_watermarks: true,
                used_structure_tree,
                ocr_text: false,
                image_positions: &[],
                images: None,
                inject_placeholders: false,
                layout_hints: hints,
                allow_single_column: true,
                cancel_token: None,
                layout_images: None,
                layout_results: None,
                table_model: crate::core::config::layout::TableModel::Disabled,
                table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
                acceleration: None,
                session_thread_budget: 1,
                split_at_formula_regions: false,
            },
            NO_TABLE_MODELS,
        )
        .expect("build native chart document");
        let joined = document
            .elements
            .iter()
            .filter(|element| element.text == "B 5, Balance")
            .count();
        let split = document
            .elements
            .windows(2)
            .filter(|pair| pair[0].text == "B" && pair[1].text == "5, Balance")
            .count();
        assert_eq!((joined, split), if expect_join { (1, 0) } else { (0, 1) });
    }
}

#[cfg(feature = "layout-detection")]
#[test]
fn table_model_preflight_uses_selected_slanet_variant() {
    use crate::core::config::layout::TableModel;

    assert_eq!(
        slanet_variant_for_table_model(TableModel::SlanetWired),
        Some("slanet_wired")
    );
    assert_eq!(
        slanet_variant_for_table_model(TableModel::SlanetWireless),
        Some("slanet_wireless")
    );
    assert_eq!(
        slanet_variant_for_table_model(TableModel::SlanetPlus),
        Some("slanet_plus")
    );
    assert_eq!(
        slanet_variant_for_table_model(TableModel::SlanetAuto),
        Some("slanet_wired")
    );
    assert_eq!(slanet_variant_for_table_model(TableModel::Tatr), None);
    assert_eq!(slanet_variant_for_table_model(TableModel::Disabled), None);
}

#[cfg(feature = "layout-detection")]
#[test]
fn unavailable_table_model_warns_and_keeps_document_structure() {
    use crate::core::config::layout::TableModel;

    let document = table_hint_document(TableModel::Tatr, LayoutHintClass::Table);
    let expected = table_hint_document(TableModel::Disabled, LayoutHintClass::Table);

    // Two table pages, so a warning raised per page rather than per document shows up as a second one.
    let table_warnings: Vec<_> = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "pdf_tables")
        .collect();
    assert_eq!(table_warnings.len(), 1, "got {:?}", document.processing_warnings);
    assert!(
        table_warnings[0].message.contains("TATR"),
        "got {:?}",
        table_warnings[0]
    );

    assert!(
        expected.processing_warnings.is_empty(),
        "a disabled table model must not warn: got {:?}",
        expected.processing_warnings
    );

    // Without the empty check, two documents that both dropped their tables would compare equal.
    assert!(
        !expected.tables.is_empty(),
        "the heuristic path must read the hinted grid as a table"
    );
    assert_eq!(table_contents(&document), table_contents(&expected));
    assert_eq!(document.elements, expected.elements);
    assert!(matches!(
        element_kind_for(&document, "Quarterly results overview"),
        Some(crate::types::internal::ElementKind::Heading { .. })
    ));
}

/// Layout is on but no region is a table, so a missing table model has nothing to degrade.
#[cfg(feature = "layout-detection")]
#[test]
fn unavailable_table_model_without_table_hints_does_not_warn() {
    use crate::core::config::layout::TableModel;

    let document = table_hint_document(TableModel::Tatr, LayoutHintClass::Text);
    let auto = table_hint_document_with(
        TableModel::SlanetAuto,
        LayoutHintClass::Text,
        LOADS_FAIL_AFTER_PREFLIGHT,
        true,
    );

    for document in [&document, &auto] {
        assert!(
            table_warnings(document).is_empty(),
            "got {:?}",
            document.processing_warnings
        );
    }
}

#[cfg(feature = "layout-detection")]
#[test]
fn table_model_is_not_probed_without_table_pages() {
    use crate::core::config::layout::TableModel;
    use std::sync::atomic::Ordering;

    let before = TABLE_MODEL_PROBES.load(Ordering::SeqCst);
    let without_tables = table_hint_document_with(TableModel::Tatr, LayoutHintClass::Text, COUNTING_TABLE_MODELS, true);
    assert_eq!(
        TABLE_MODEL_PROBES.load(Ordering::SeqCst),
        before,
        "no Table hint, so the table model must not be loaded"
    );
    assert!(table_warnings(&without_tables).is_empty());

    let with_tables = table_hint_document_with(TableModel::Tatr, LayoutHintClass::Table, COUNTING_TABLE_MODELS, true);
    assert_eq!(
        TABLE_MODEL_PROBES.load(Ordering::SeqCst),
        before + 1,
        "Table hints must still probe the table model once"
    );
    assert_eq!(table_warnings(&with_tables).len(), 1);
}

#[cfg(feature = "layout-detection")]
#[test]
fn should_warn_and_keep_structure_when_the_table_model_fails_to_load_after_the_preflight() {
    use crate::core::config::layout::TableModel;

    let expected = table_hint_document(TableModel::Disabled, LayoutHintClass::Table);
    assert!(!expected.tables.is_empty());
    for (table_model, model_name) in [
        (TableModel::Tatr, "TATR"),
        (TableModel::SlanetWired, "SLANeXT"),
        (TableModel::SlanetWireless, "SLANeXT"),
        (TableModel::SlanetPlus, "SLANeXT"),
        (TableModel::SlanetAuto, "SLANeXT (auto)"),
    ] {
        let document = table_hint_document_with(table_model, LayoutHintClass::Table, LOADS_FAIL_AFTER_PREFLIGHT, true);

        let warnings = table_warnings(&document);
        assert_eq!(warnings.len(), 1, "{table_model:?}: got {warnings:?}");
        assert!(
            warnings[0].contains(&format!("the {model_name} table model could not be loaded for a page")),
            "{table_model:?}: got {warnings:?}"
        );
        assert_eq!(table_contents(&document), table_contents(&expected), "{table_model:?}");
        assert_eq!(document.elements, expected.elements, "{table_model:?}");
    }
}

#[test]
fn touching_ruled_sections_keep_rows_while_text_fragments_stitch() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["H3", "H4"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["a", "b"], &["c", "d"]]);
    let tables = vec![top.clone(), bottom.clone()];

    let ruled = stitch_fragmented_tables(&tables, &[], 2, &[]);
    assert_eq!(
        ruled.iter().map(|table| &table.cells).collect::<Vec<_>>(),
        [&top.cells, &bottom.cells]
    );

    let text = stitch_fragmented_tables(&tables, &[], 0, &[]);
    assert_eq!(text.len(), 1);
    assert_eq!(text[0].cells, [["H1 H3", "H2 H4"], ["a c", "b d"]]);
}

#[test]
fn completed_tables_are_not_restitched() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["H3", "H4"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["a", "b"], &["c", "d"]]);

    let complete = stitch_fragmented_tables(&[top.clone(), bottom.clone()], &[], 0, &[true, true]);
    assert_eq!(
        complete.len(),
        2,
        "completed rejoined tables must not collapse into one row"
    );
    assert_eq!(complete[0].cells, top.cells);
    assert_eq!(complete[1].cells, bottom.cells);

    let fragments = stitch_fragmented_tables(&[top, bottom], &[], 0, &[false, false]);
    assert_eq!(
        fragments.len(),
        1,
        "ordinary heuristic fragments stay eligible for stitching"
    );
}

#[test]
fn completed_tables_keep_their_rows_out_of_trailing_recovery() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["a", "b"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["c", "d"], &["e", "f"]]);
    let completed = cell_table(1, (0.0, 30.0, 100.0, 60.0), &[&["g", "h"], &["i", "j"]]);
    let mut first = printed_at("12 34", 10.0, 50.0);
    first.width = 80.0;
    let mut second = printed_at("56 78", 10.0, 40.0);
    second.width = 80.0;
    let pages = vec![vec![first, second]];

    let stitched = stitch_fragmented_tables(
        &[top.clone(), bottom.clone(), completed.clone()],
        &pages,
        0,
        &[false, false, true],
    );
    assert_eq!(stitched.len(), 2, "the completed table stays its own entry");
    let chain = stitched
        .iter()
        .find(|table| table.bounding_box.is_some_and(|bbox| bbox.y0 == 70.0))
        .expect("stitched ordinary chain");
    assert_eq!(
        chain.cells,
        [["H1 a", "H2 b"], ["c e", "d f"]],
        "rows inside the completed table's bbox must not be absorbed"
    );

    let control = stitch_fragmented_tables(&[top, bottom, completed], &pages, 0, &[false, false, false]);
    let control_chain = control
        .iter()
        .find(|table| table.bounding_box.is_some_and(|bbox| bbox.y0 < 70.0))
        .expect("control chain");
    assert!(
        control_chain.cells.len() > 2,
        "without the completed signal, trailing recovery absorbs the same rows"
    );
}

#[test]
fn splits_a_recovery_band_at_the_completed_table_boundary() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["a", "b"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["c", "d"], &["e", "f"]]);
    let completed = cell_table(1, (0.0, 10.0, 100.0, 50.0), &[&["g", "h"], &["i", "j"]]);
    let mut continuation = printed_at("12 34", 10.0, 58.0);
    continuation.width = 80.0;
    continuation.height = 10.0;
    let mut owned = printed_at("56 78", 10.0, 40.0);
    owned.width = 80.0;
    owned.height = 10.0;
    let pages = vec![vec![continuation, owned]];

    let stitched = stitch_fragmented_tables(&[top, bottom, completed], &pages, 0, &[false, false, true]);

    assert_eq!(stitched.len(), 2, "the completed table stays its own entry");
    let chain = stitched
        .iter()
        .find(|table| table.bounding_box.is_some_and(|bbox| bbox.y0 == 58.0))
        .expect("chain with the recovered continuation row");
    assert_eq!(chain.cells.len(), 3, "the row above the completed table is recovered");
    assert_eq!(chain.cells.last().unwrap(), &["12", "34"]);
    assert!(
        chain.cells.iter().flatten().all(|cell| cell != "56" && cell != "78"),
        "the row inside the completed table stays out: {:?}",
        chain.cells
    );
}

#[test]
fn does_not_mix_words_from_both_sides_of_a_completed_table() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["a", "b"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["c", "d"], &["e", "f"]]);
    let completed = cell_table(1, (0.0, 40.0, 100.0, 50.0), &[&["g", "h"], &["i", "j"]]);
    let mut above = printed_at("12 34", 10.0, 58.0);
    above.width = 80.0;
    above.height = 10.0;
    let mut inside = printed_at("56 78", 10.0, 40.0);
    inside.width = 80.0;
    inside.height = 10.0;
    let mut below = printed_at("90 11", 10.0, 26.0);
    below.width = 80.0;
    below.height = 10.0;
    let pages = vec![vec![above, inside, below]];

    let stitched = stitch_fragmented_tables(&[top, bottom, completed], &pages, 0, &[false, false, true]);

    assert_eq!(stitched.len(), 2);
    let chain = stitched
        .iter()
        .find(|table| table.bounding_box.is_some_and(|bbox| bbox.y0 == 58.0))
        .expect("chain with only the row above the completed table");
    assert_eq!(chain.cells.len(), 3);
    assert_eq!(chain.cells.last().unwrap(), &["12", "34"]);
    assert!(
        chain
            .cells
            .iter()
            .flatten()
            .all(|cell| !["56", "78", "90", "11"].contains(&cell.as_str())),
        "rows at and below the completed table stay out: {:?}",
        chain.cells
    );
}

#[test]
fn trailing_recovery_appends_no_words_of_a_diagonal_watermark() {
    let top = cell_table(1, (0.0, 90.0, 150.0, 110.0), &[&["H1", "H2", "H3"], &["a", "b", "c"]]);
    let bottom = cell_table(1, (0.0, 70.0, 150.0, 90.0), &[&["d", "e", "f"], &["g", "h", "i"]]);
    let stitch_over = |rotation_degrees: f32, origins: [(f32, f32); 3]| {
        let mut body = printed_at("Upright body text that outweighs the mark", 10.0, 700.0);
        body.width = 140.0;
        let mut page = vec![body];
        for (text, (x, y)) in ["SYNTHETIC", "NOT", "REAL"].into_iter().zip(origins) {
            let mut word = printed_at(text, x, y);
            word.width = 15.0;
            word.height = 10.0;
            word.rotation_degrees = rotation_degrees;
            page.push(word);
        }
        stitch_fragmented_tables(&[top.clone(), bottom.clone()], &[page], 0, &[false, false])
    };

    let upright = stitch_over(0.0, [(5.0, 58.0), (65.0, 58.0), (125.0, 58.0)]);
    assert_eq!(upright[0].cells.last().unwrap(), &["SYNTHETIC", "NOT", "REAL"]);

    // Origins on one 45-degree baseline below the table. ~keep
    let marked = stitch_over(45.0, [(5.0, 5.0), (30.0, 30.0), (55.0, 55.0)]);
    assert_eq!(marked[0].cells, [["H1 a", "H2 b", "H3 c"], ["d g", "e h", "f i"]]);
    assert_eq!(marked[0].bounding_box.map(|bbox| bbox.y0), Some(70.0));
}

#[test]
fn ruled_fragments_with_a_small_gap_still_stitch() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["H3", "H4"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["a", "b"], &["c", "d"]]);
    let result = stitch_fragmented_tables(&[top, bottom], &[], 2, &[]);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].cells, [["H1 H3", "H2 H4"], ["a c", "b d"]]);
}

/// Issue #1297: fragments of one physical table (stitched into a single
/// chain) collapse into one `tables[]` entry, which naturally carries one
/// `table_id`. A separate, non-adjacent table gets a distinct id.
#[test]
fn stitched_fragments_share_one_table_id_distinct_tables_differ() {
    let frag_top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"]]);
    let frag_bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["a", "b"]]);
    let other_page_table = cell_table(2, (0.0, 0.0, 100.0, 20.0), &[&["X", "Y"]]);

    let all_page_segments: Vec<Vec<SegmentData>> = Vec::new();
    let result = stitch_and_emit(
        vec![frag_top, frag_bottom, other_page_table],
        Vec::new(),
        &all_page_segments,
    );

    assert_eq!(result.len(), 2, "the two page-1 fragments must stitch into one table");

    let page_1_table = result
        .iter()
        .find(|t| t.page_number == 1)
        .expect("page 1 table present");
    let page_2_table = result
        .iter()
        .find(|t| t.page_number == 2)
        .expect("page 2 table present");

    assert_eq!(page_1_table.cells.len(), 2, "stitched chain has both fragments' rows");
    assert!(page_1_table.table_id.is_some(), "stitched table must have a table_id");
    assert!(page_2_table.table_id.is_some(), "unrelated table must have a table_id");
    assert_ne!(
        page_1_table.table_id, page_2_table.table_id,
        "distinct physical tables must have distinct ids"
    );
}

/// Issue #1297: `table_id` assignment must be deterministic across runs
/// for the same input (no randomness, no wall-clock dependence).
#[test]
fn table_id_assignment_is_deterministic_across_runs() {
    let build_input = || {
        vec![
            cell_table(2, (0.0, 0.0, 100.0, 20.0), &[&["X", "Y"]]),
            cell_table(1, (0.0, 0.0, 100.0, 20.0), &[&["A", "B"]]),
        ]
    };
    let all_page_segments: Vec<Vec<SegmentData>> = Vec::new();

    let first_run = stitch_and_emit(build_input(), Vec::new(), &all_page_segments);
    let second_run = stitch_and_emit(build_input(), Vec::new(), &all_page_segments);

    let first_ids: Vec<_> = first_run.iter().map(|t| (t.page_number, t.table_id.clone())).collect();
    let second_ids: Vec<_> = second_run.iter().map(|t| (t.page_number, t.table_id.clone())).collect();
    assert_eq!(first_ids, second_ids, "table_id assignment must be deterministic");
}

/// Issue #1297: declared columns survive stitching and standalone emission.
#[test]
fn stitching_preserves_declared_columns_on_merged_and_standalone_fragments() {
    let mut frag_top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"]]);
    frag_top.columns = frag_top.cells.first().cloned();
    let frag_bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["a", "b"]]);
    let mut standalone = cell_table(3, (0.0, 0.0, 100.0, 20.0), &[&["Name", "Age"], &["Alice", "30"]]);
    standalone.columns = standalone.cells.first().cloned();

    let all_page_segments: Vec<Vec<SegmentData>> = Vec::new();
    let result = stitch_and_emit(vec![frag_top, frag_bottom, standalone], Vec::new(), &all_page_segments);

    let stitched = result.iter().find(|t| t.page_number == 1).unwrap();
    assert_eq!(
        stitched.columns,
        Some(vec!["H1".to_string(), "H2".to_string()]),
        "stitched table's declared columns survive merging"
    );

    let standalone_result = result.iter().find(|t| t.page_number == 3).unwrap();
    assert_eq!(
        standalone_result.columns,
        Some(vec!["Name".to_string(), "Age".to_string()]),
        "a standalone fragment retains its declared columns"
    );
}

/// Issue #1297 code review (Finding 1): a layout-detected table (never
/// passed through `stitch_fragmented_tables`, only appended in
/// `prepare_emitted_tables`) must still receive a `table_id` and
/// declared `columns` once it survives dedup into the final emitted set.
#[test]
fn layout_detected_table_surviving_dedup_gets_table_id_and_columns() {
    let native = cell_table(1, (0.0, 0.0, 100.0, 20.0), &[&["A", "B"]]);
    let mut layout_only = cell_table(2, (0.0, 0.0, 100.0, 20.0), &[&["Layout1", "Layout2"], &["x", "y"]]);
    layout_only.columns = layout_only.cells.first().cloned();

    let all_page_segments: Vec<Vec<SegmentData>> = Vec::new();
    let result = stitch_and_emit(vec![native], vec![layout_only], &all_page_segments);

    assert_eq!(
        result.len(),
        2,
        "both the native and layout-detected tables must be emitted"
    );
    let layout_result = result
        .iter()
        .find(|t| t.page_number == 2)
        .expect("layout-detected table survives into the emitted set");

    assert!(
        layout_result.table_id.is_some(),
        "a layout-detected table must receive a table_id, not just native tables"
    );
    assert_eq!(
        layout_result.columns,
        Some(vec!["Layout1".to_string(), "Layout2".to_string()]),
        "a layout-detected table must retain its declared columns"
    );
}

#[test]
fn identical_markdown_tables_collapse_despite_missing_bbox() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![crate::types::Table {
        cells: vec![vec!["| a | b |".into()]],
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    }];
    let layout = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "| a | b |")];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.len(),
        1,
        "byte-identical markdown on the same page collapses even when one table has no bbox"
    );
}

#[test]
fn identical_tables_keep_disjoint_footprints_and_collapse_same_footprint() {
    let left = ov_table(1, (0.0, 0.0, 10.0, 10.0), "same");
    let right = ov_table(1, (20.0, 0.0, 30.0, 10.0), "same");
    let mut tables = vec![left.clone(), left, right.clone(), right];
    deduplicate_identical_tables(&mut tables, &[]);
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].bounding_box.unwrap().x0, 0.0);
    assert_eq!(tables[1].bounding_box.unwrap().x0, 20.0);
}

#[test]
fn missing_or_invalid_bounds_cannot_hide_disjoint_identical_tables() {
    let left = ov_table(1, (0.0, 0.0, 10.0, 10.0), "same");
    let right = ov_table(1, (20.0, 0.0, 30.0, 10.0), "same");
    let mut missing = left.clone();
    missing.bounding_box = None;
    for unpositioned in [
        missing,
        ov_table(1, (f64::NAN, 0.0, 10.0, 10.0), "same"),
        ov_table(1, (0.0, 0.0, f64::INFINITY, 10.0), "same"),
        ov_table(1, (0.0, 0.0, 0.0, 10.0), "same"),
        ov_table(1, (10.0, 0.0, 0.0, 10.0), "same"),
    ] {
        let mut tables = vec![unpositioned.clone(), left.clone(), right.clone(), unpositioned.clone()];
        deduplicate_identical_tables(&mut tables, &[]);
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].bounding_box.unwrap().x0, 0.0);
        assert_eq!(tables[1].bounding_box.unwrap().x0, 20.0);

        let mut tables = vec![unpositioned.clone(), unpositioned];
        deduplicate_identical_tables(&mut tables, &[]);
        assert_eq!(tables.len(), 1);
    }
}

#[test]
fn exact_dedup_full_path_rejects_infinite_bounds_before_overlap() {
    use crate::core::config::layout::TableOverlapPreference;

    let invalid = ov_table(1, (0.0, 0.0, f64::INFINITY, 100.0), "same");
    let valid = ov_table(1, (0.0, 0.0, 100.0, 100.0), "same");
    for input in [[invalid.clone(), valid.clone()], [valid.clone(), invalid.clone()]] {
        let emitted = prepare_emitted_tables(&input, Vec::new(), TableOverlapPreference::Content, &[]);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].bounding_box.unwrap().x1, 100.0);
    }
}

#[test]
fn exact_dedup_full_path_keeps_overlapping_native_occurrences_printed_twice() {
    use crate::core::config::layout::TableOverlapPreference;

    let left = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let right = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let mut page = printed_cells(&[&left, &right]);
    for segment in page[0].iter_mut().skip(4) {
        segment.x += 65.0;
    }
    for input in [[left.clone(), right.clone()], [right.clone(), left.clone()]] {
        assert_eq!(kept_after_dedup(input.to_vec(), &page), 2);
        let emitted = prepare_emitted_tables(&input, Vec::new(), TableOverlapPreference::Content, &page);
        assert_eq!(emitted.len(), 2);
    }
}

#[test]
fn exact_dedup_full_path_keeps_two_disjoint_copies_over_their_broad_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;

    let left = cell_table(1, (0.0, 0.0, 40.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let right = cell_table(1, (60.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let broad = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = printed_cells(&[&left, &right]);
    for input in [
        [broad.clone(), left.clone(), right.clone()],
        [right.clone(), left.clone(), broad.clone()],
    ] {
        let emitted = prepare_emitted_tables(&input, Vec::new(), TableOverlapPreference::Content, &page);
        assert_eq!(emitted.len(), 2);
        assert!(emitted.iter().all(|table| {
            let bbox = table.bounding_box.unwrap();
            bbox.x1 - bbox.x0 == 40.0
        }));
    }
}

#[test]
fn exact_dedup_second_review_counts_shared_weak_overlap_once() {
    use crate::core::config::layout::TableOverlapPreference;

    let left = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let right = cell_table(1, (60.0, 0.0, 160.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let mut shared = printed_cells(&[&right]);
    for segment in &mut shared[0] {
        segment.x += 5.0;
    }
    let mut independent = printed_cells(&[&left, &right]);
    for segment in independent[0].iter_mut().skip(4) {
        segment.x += 50.0;
    }
    let weakly_overlapping = [left.clone(), right.clone()];
    let disjoint_right = cell_table(1, (110.0, 0.0, 170.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    for input in [weakly_overlapping, [right, left]] {
        let emitted = prepare_emitted_tables(&input, Vec::new(), TableOverlapPreference::Content, &shared);
        assert_eq!(emitted.len(), 1, "one printed occurrence in the common strip");
        let emitted = prepare_emitted_tables(&input, Vec::new(), TableOverlapPreference::Content, &independent);
        assert_eq!(emitted.len(), 2, "two independently printed occurrences");
        let disjoint = [
            input
                .iter()
                .find(|table| table.bounding_box.unwrap().x0 == 0.0)
                .unwrap()
                .clone(),
            disjoint_right.clone(),
        ];
        let emitted = prepare_emitted_tables(&disjoint, Vec::new(), TableOverlapPreference::Content, &independent);
        assert_eq!(emitted.len(), 2, "disjoint occurrences remain independent");
    }
}

#[test]
fn exact_dedup_second_review_rejected_enclosing_parent_cannot_protect_layout_cohort() {
    use crate::core::config::layout::TableOverlapPreference;

    let cells: &[&[&str]] = &[&["alpha", "1"], &["beta", "2"]];
    let left = cell_table(1, (0.0, 0.0, 35.0, 100.0), cells);
    let right = cell_table(1, (65.0, 0.0, 100.0, 100.0), cells);
    let broad = cell_table(1, (0.0, 0.0, 100.0, 100.0), cells);
    let layout = vec![
        cell_table(1, (0.0, 0.0, 49.0, 100.0), &[&["L"]]),
        cell_table(1, (51.0, 0.0, 100.0, 100.0), &[&["R"]]),
    ];
    let page = printed_cells(&[&left, &right]);
    for input in [
        [broad.clone(), left.clone(), right.clone()],
        [right.clone(), left.clone(), broad.clone()],
    ] {
        let emitted = prepare_emitted_tables(&input, layout.clone(), TableOverlapPreference::Content, &page);
        assert_eq!(emitted.len(), 2);
        assert!(
            emitted.iter().all(|table| table.cells == left.cells),
            "keep the two native grids"
        );
    }
}

#[test]
fn exact_dedup_mixed_origin_weak_overlap_honors_preference() {
    use crate::core::config::layout::TableOverlapPreference;

    let ([native, layout], shared, independent) = weak_overlap_origin_fixture();
    for (preference, winner) in [
        (TableOverlapPreference::Native, &native),
        (TableOverlapPreference::Layout, &layout),
        (TableOverlapPreference::Content, &native),
    ] {
        let emit = |page: &[Vec<SegmentData>]| {
            prepare_emitted_tables(std::slice::from_ref(&native), vec![layout.clone()], preference, page)
        };
        assert_eq!(emit(&independent).len(), 2, "{preference:?}");
        assert_eq!(emit(&[]).len(), 2, "{preference:?}: no source evidence");
        let emitted = emit(&shared);
        assert_eq!(emitted.len(), 1, "{preference:?}");
        assert_eq!(emitted[0].bounding_box.unwrap().x0, winner.bounding_box.unwrap().x0);
    }
}

#[test]
fn exact_dedup_layout_origin_weak_overlap_counts_printed_occurrences() {
    use crate::core::config::layout::TableOverlapPreference;

    let ([left, right], shared, independent) = weak_overlap_origin_fixture();
    for layout in [vec![left.clone(), right.clone()], vec![right, left]] {
        let emit = |page: &[Vec<SegmentData>]| {
            prepare_emitted_tables(&[], layout.clone(), TableOverlapPreference::Content, page)
        };
        assert_eq!(emit(&independent).len(), 2);
        let emitted = emit(&shared);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].bounding_box.unwrap().x0, layout[0].bounding_box.unwrap().x0);
    }
}

#[test]
fn sparse_currency_affix_columns_merge_into_financial_values() {
    use crate::core::config::layout::TableOverlapPreference;

    let mut cells = vec![vec![
        "Security".into(),
        String::new(),
        "Par (000)".into(),
        String::new(),
        "Value".into(),
    ]];
    for index in 0..12 {
        cells.push(vec![
            format!("Bond {index}"),
            if index == 0 { "USD".into() } else { String::new() },
            format!("{},000", index + 1),
            if index == 0 { "$".into() } else { String::new() },
            format!("{},500", index + 1),
        ]);
    }
    let table = crate::types::Table {
        cells,
        page_number: 1,
        ..Default::default()
    };

    let emitted = prepare_emitted_tables(&[table], Vec::new(), TableOverlapPreference::Content, &[]);

    assert_eq!(emitted[0].cells[0], ["Security", "Par (000)", "Value"]);
    assert_eq!(emitted[0].cells[1], ["Bond 0", "USD 1,000", "$ 1,500"]);
    assert_eq!(
        emitted[0].columns,
        Some(vec!["Security".into(), "Par (000)".into(), "Value".into()])
    );
    assert!(crate::table_to_markdown(&emitted[0]).starts_with("| Security | Par (000) | Value |"));
}

#[test]
fn wrapped_financial_rows_fold_into_value_bearing_records() {
    let mut cells = vec![
        vec!["Security".into(), "Par (000)".into(), "Value".into()],
        vec!["Region (continued)".into(), String::new(), String::new()],
    ];
    for index in 0..8 {
        cells.push(vec![format!("Asset {index}, Series"), String::new(), String::new()]);
        cells.push(vec!["Class A, variable rate".into(), String::new(), String::new()]);
        cells.push(vec![
            "maturing in 2035".into(),
            format!("{},000", index + 1),
            format!("$ {},500", index + 1),
        ]);
    }
    let mut tables = vec![crate::types::Table {
        cells,
        ..Default::default()
    }];

    normalize_wrapped_financial_rows(&mut tables);

    assert_eq!(tables[0].cells.len(), 10);
    assert_eq!(
        tables[0].cells[1],
        ["Region (continued)", "", ""],
        "the first descriptor-only section label must remain its own row"
    );
    assert_eq!(
        tables[0].cells[2],
        [
            "Asset 0, Series Class A, variable rate maturing in 2035",
            "1,000",
            "$ 1,500"
        ]
    );
    assert!(
        crate::table_to_markdown(&tables[0])
            .contains("| Asset 7, Series Class A, variable rate maturing in 2035 | 8,000 | $ 8,500 |")
    );
}

#[test]
fn wrapped_financial_rows_preserve_interior_section_boundaries() {
    let mut cells = vec![
        vec!["Security".into(), "Par".into(), "Value".into()],
        vec!["Region A (continued)".into(), String::new(), String::new()],
    ];
    for index in 0..4 {
        cells.push(vec![format!("Wrapped asset {index}"), String::new(), String::new()]);
        cells.push(vec!["final line".into(), String::new(), String::new()]);
        cells.push(vec![
            "matures 2035".into(),
            format!("{}", index + 1),
            format!("{}", index + 101),
        ]);
    }
    cells.push(vec![
        "Unanchored text before section".into(),
        String::new(),
        String::new(),
    ]);
    cells.push(vec!["Region B — 2.0%".into(), String::new(), String::new()]);
    for index in 4..8 {
        cells.push(vec![format!("Wrapped asset {index}"), String::new(), String::new()]);
        cells.push(vec!["final line".into(), String::new(), String::new()]);
        cells.push(vec![
            "matures 2035".into(),
            format!("{}", index + 1),
            format!("{}", index + 101),
        ]);
    }
    let mut tables = vec![crate::types::Table {
        cells,
        ..Default::default()
    }];

    normalize_wrapped_financial_rows(&mut tables);

    let section_index = tables[0]
        .cells
        .iter()
        .position(|row| row[0] == "Region B — 2.0%")
        .expect("interior section label");
    assert_eq!(
        tables[0].cells[section_index - 1],
        ["Unanchored text before section", "", ""],
        "pending descriptors must flush unchanged before a new section"
    );
    assert_eq!(tables[0].cells[section_index], ["Region B — 2.0%", "", ""]);
    assert_eq!(
        tables[0].cells[section_index + 1],
        ["Wrapped asset 4 final line matures 2035", "5", "105"],
        "folding may resume after the section boundary"
    );
}

#[test]
fn financial_section_label_accepts_allocation_with_footnote() {
    let row = vec!["Regional allocation — 0.6%(b)".into(), String::new(), String::new()];

    assert!(is_financial_section_label(&row));
}

#[test]
fn financial_section_label_rejects_coupon_description_after_percentage() {
    let row = vec!["ACME notes — 5.0% senior notes".into(), String::new(), String::new()];

    assert!(!is_financial_section_label(&row));
}

#[test]
fn wrapped_financial_rows_fold_without_a_section_label() {
    let mut cells = vec![vec!["Security".into(), "Par".into(), "Value".into()]];
    for index in 0..8 {
        cells.push(vec![format!("Asset {index}, Series"), String::new(), String::new()]);
        cells.push(vec!["Class A, variable rate".into(), String::new(), String::new()]);
        cells.push(vec![
            "maturing in 2035".into(),
            format!("{},000", index + 1),
            format!("{},500", index + 1),
        ]);
    }
    let mut tables = vec![crate::types::Table {
        cells,
        ..Default::default()
    }];

    normalize_wrapped_financial_rows(&mut tables);

    assert_eq!(tables[0].cells.len(), 9);
    assert_eq!(
        tables[0].cells[1],
        [
            "Asset 0, Series Class A, variable rate maturing in 2035",
            "1,000",
            "1,500"
        ]
    );
}

#[test]
fn wrapped_financial_row_folding_preserves_tokens_and_trailing_text() {
    let mut cells = vec![
        vec!["Security".into(), "Par".into(), "Value".into()],
        vec!["Region".into(), String::new(), String::new()],
    ];
    for index in 0..8 {
        cells.push(vec![format!("Wrapped asset {index}"), String::new(), String::new()]);
        cells.push(vec![
            "final line".into(),
            format!("{}", index + 1),
            format!("{}", index + 101),
        ]);
    }
    cells.push(vec!["Unanchored trailing note".into(), String::new(), String::new()]);
    let before_tokens = cells
        .iter()
        .flatten()
        .flat_map(|cell| cell.split_whitespace())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut tables = vec![crate::types::Table {
        cells,
        ..Default::default()
    }];

    normalize_wrapped_financial_rows(&mut tables);

    let after_tokens = tables[0]
        .cells
        .iter()
        .flatten()
        .flat_map(|cell| cell.split_whitespace())
        .map(str::to_string)
        .collect::<Vec<_>>();
    assert_eq!(after_tokens, before_tokens);
    assert_eq!(
        tables[0].cells.last().expect("trailing row"),
        &["Unanchored trailing note", "", ""],
        "descriptor-only text without an immediately following value row must not fold"
    );
}

#[test]
fn wrapped_financial_row_folding_requires_strict_financial_density() {
    let build_cells = |header: [&str; 3], continuation_rows: usize| {
        let mut cells = vec![
            header.map(str::to_string).to_vec(),
            vec!["Section".into(), String::new(), String::new()],
        ];
        for index in 0..8 {
            if index < continuation_rows {
                cells.push(vec![format!("Wrapped {index}"), String::new(), String::new()]);
            }
            cells.push(vec![
                format!("Asset {index}"),
                format!("{}", index + 1),
                format!("{}", index + 101),
            ]);
        }
        cells
    };
    let non_financial = build_cells(["Name", "Owner", "Status"], 8);
    let balanced = build_cells(["Security", "Par", "Value"], 7);
    let mut tables = vec![
        crate::types::Table {
            cells: non_financial.clone(),
            ..Default::default()
        },
        crate::types::Table {
            cells: balanced.clone(),
            ..Default::default()
        },
    ];

    normalize_wrapped_financial_rows(&mut tables);

    assert_eq!(tables[0].cells, non_financial);
    assert_eq!(
        tables[1].cells, balanced,
        "descriptor-only rows must outnumber value-bearing rows after the section label"
    );
}

#[test]
fn named_or_non_currency_columns_are_not_collapsed() {
    let build_table = |source_header: &str, source_value: &str| {
        let mut cells = vec![vec!["Security".into(), source_header.into(), "Value".into()]];
        for index in 0..12 {
            cells.push(vec![
                format!("Asset {index}"),
                if index == 0 { source_value.into() } else { String::new() },
                format!("{index},000"),
            ]);
        }
        crate::types::Table {
            cells,
            ..Default::default()
        }
    };
    let mut tables = vec![build_table("Currency", "USD"), build_table("", "kg")];

    normalize_sparse_currency_affix_columns(&mut tables);

    assert_eq!(
        tables[0].cells[0].len(),
        3,
        "an explicitly named Currency column is semantic"
    );
    assert_eq!(
        tables[1].cells[0].len(),
        3,
        "an arbitrary sparse unit is not a currency marker"
    );
}

#[test]
fn dense_currency_columns_are_not_collapsed() {
    let mut cells = vec![vec!["Security".into(), String::new(), "Value".into()]];
    for index in 0..10 {
        cells.push(vec![
            format!("Asset {index}"),
            if index < 2 { "USD".into() } else { String::new() },
            format!("{index},000"),
        ]);
    }
    let mut tables = vec![crate::types::Table {
        cells,
        ..Default::default()
    }];

    normalize_sparse_currency_affix_columns(&mut tables);

    assert_eq!(tables[0].cells[0].len(), 3);
}

#[test]
fn currency_marker_without_target_value_is_preserved() {
    let mut cells = vec![vec!["Security".into(), String::new(), "Value".into()]];
    cells.push(vec!["Currency declaration".into(), "USD".into(), String::new()]);
    for index in 0..11 {
        cells.push(vec![format!("Asset {index}"), String::new(), format!("{index},000")]);
    }
    let mut tables = vec![crate::types::Table {
        cells,
        ..Default::default()
    }];

    normalize_sparse_currency_affix_columns(&mut tables);

    assert_eq!(tables[0].cells[0].len(), 3);
    assert_eq!(tables[0].cells[1][1], "USD");
}

#[test]
fn dedup_content_preference_keeps_larger_table() {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "a"),
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "bbbbbbbbbb"),
    ];
    deduplicate_overlapping_tables(&mut tables, 1, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1);
    assert_eq!(
        table_label(&tables[0]),
        "bbbbbbbbbb",
        "Content keeps the larger (layout) table"
    );
}

#[test]
fn dedup_native_preference_keeps_native_even_when_smaller() {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "a"),
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "bbbbbbbbbb"),
    ];
    deduplicate_overlapping_tables(&mut tables, 1, TableOverlapPreference::Native, &[]);
    assert_eq!(tables.len(), 1);
    assert_eq!(
        table_label(&tables[0]),
        "a",
        "Native preference keeps native over a larger layout table"
    );
}

#[test]
fn dedup_layout_preference_keeps_layout_even_when_smaller() {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "aaaaaaaaaa"),
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "b"),
    ];
    deduplicate_overlapping_tables(&mut tables, 1, TableOverlapPreference::Layout, &[]);
    assert_eq!(tables.len(), 1);
    assert_eq!(
        table_label(&tables[0]),
        "b",
        "Layout preference keeps layout over a larger native table"
    );
}

#[test]
fn dedup_native_preference_falls_back_to_content_for_same_origin() {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "a"),
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "bbbbbbbbbb"),
    ];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Native, &[]);
    assert_eq!(tables.len(), 1);
    assert_eq!(
        table_label(&tables[0]),
        "bbbbbbbbbb",
        "same-origin overlap falls back to content"
    );
}

#[test]
fn dedup_non_overlapping_tables_both_kept() {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "a"),
        ov_table(1, (200.0, 200.0, 300.0, 300.0), "b"),
    ];
    deduplicate_overlapping_tables(&mut tables, 1, TableOverlapPreference::Native, &[]);
    assert_eq!(tables.len(), 2, "non-overlapping tables are both kept");
}

#[test]
fn dedup_keeps_a_native_table_whose_box_overlaps_a_grid_that_does_not_hold_its_rows() {
    use crate::core::config::layout::TableOverlapPreference;
    let claims = cell_table(
        1,
        (73.0, 640.0, 296.0, 666.0),
        &[
            &["Claims Trend Increase:", "3.60% 4.00% 2.00%"],
            &["Aging Factor:", "1.80% 1.80% 1.80%"],
            &["Claims Trend Factor:", "5.46% 5.87% 3.84%"],
        ],
    );
    let page = printed_cells(&[&serff_assumptions_grid(), &claims]);
    let mut tables = vec![serff_assumptions_grid(), claims];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, &page);
    assert_eq!(tables.len(), 2, "the Claims Trend rows exist only in their own table");
    assert_eq!(tables[1].cells[2][0], "Claims Trend Factor:");
}

#[test]
fn dedup_without_page_text_drops_a_native_pass_that_repeats_the_rows_of_a_larger_grid() {
    use crate::core::config::layout::TableOverlapPreference;
    let repeat = cell_table(
        1,
        (73.0, 649.0, 538.0, 690.0),
        &[
            &["Requested Rate Increase: 3.60% 4.00% 2.00%"],
            &["Aging Factor: 1.80% 1.80% 1.80%", "Lapse Rate: 7.50% 5.00% 5.00%"],
            &["Premium Trend Rate: 5.46% 5.87% 3.84%"],
        ],
    );
    let mut tables = vec![repeat, serff_assumptions_grid()];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].cells.len(), 5);
}

#[test]
fn dedup_drops_near_coincident_native_redetections_even_when_their_rows_differ() {
    use crate::core::config::layout::TableOverlapPreference;
    let wide = cell_table(
        1,
        (206.8, 565.5, 480.1, 674.4),
        &[
            &["20", "", "20"],
            &["A)", "", "A)"],
            &["\u{3bc}", "", "\u{3bc}"],
            &["0", "", "0"],
            &["Current (", "", "Current ("],
            &["Voltage (V)", "", ""],
        ],
    );
    let narrow = cell_table(
        1,
        (195.0, 567.4, 480.1, 674.4),
        &[
            &["(a)", "(b)", ""],
            &["\u{393} =0.2 : \u{393} =0.4", "", "\u{393} =0.2 : \u{393} =0.4"],
            &["40", "", "40"],
        ],
    );
    let mut tables = vec![wide, narrow];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1, "one region detected twice yields one table");
}

#[test]
fn dedup_without_page_text_counts_exactly_half_shared_rows_as_a_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let large = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "1"], &["beta", "2"], &["gamma", "3"], &["delta", "4"]],
    );
    let half = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["other", "9"]]);
    let mut tables = vec![large, half];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].cells.len(), 4);
}

#[test]
fn dedup_drops_a_pass_whose_merged_rows_only_repeat_the_words_the_page_prints_once() {
    let grid = serff_assumptions_grid();
    let merged = cell_table(
        1,
        (73.0, 649.0, 538.0, 690.0),
        &[&[
            "Requested Rate Increase: 3.60% 4.00% 2.00% Aging Factor: 1.80% 1.80% 1.80% Lapse Rate: 7.50% 5.00% 5.00%",
            "Premium Trend Rate: 5.46% 5.87% 3.84%",
        ]],
    );
    let page = printed_cells(&[&grid]);
    assert_eq!(
        kept_after_dedup(vec![merged, grid], &page),
        1,
        "no merged row fits a row of the grid, yet every word is already printed"
    );
}

#[test]
fn dedup_drops_the_short_partner_of_a_long_duplicate_that_regroups_its_words() {
    let words: Vec<String> = (0..13).map(|n| format!("item{n} qty{n}")).collect();
    let long_rows: Vec<Vec<&str>> = words.iter().map(|row| vec![row.as_str()]).collect();
    let long_refs: Vec<&[&str]> = long_rows.iter().map(Vec::as_slice).collect();
    let long = cell_table(1, (0.0, 0.0, 100.0, 200.0), &long_refs);
    let pairs: Vec<String> = (0..5)
        .rev()
        .map(|n| format!("{} {}", words[2 * n], words[2 * n + 1]))
        .collect();
    let short_rows: Vec<Vec<&str>> = pairs.iter().map(|row| vec![row.as_str()]).collect();
    let short_refs: Vec<&[&str]> = short_rows.iter().map(Vec::as_slice).collect();
    let short = cell_table(1, (0.0, 20.0, 100.0, 180.0), &short_refs);
    let page = printed_cells(&[&long]);
    assert_eq!(
        kept_after_dedup(vec![short, long], &page),
        1,
        "five rows that regroup and reorder rows of the 13-row table add no word"
    );
}

#[test]
fn dedup_keeps_a_table_whose_words_the_page_prints_and_no_other_table_does() {
    let grid = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let other = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["gamma", "3"], &["delta", "4"]]);
    let page = printed_cells(&[&grid, &other]);
    assert_eq!(kept_after_dedup(vec![grid, other], &page), 2);
}

#[test]
fn dedup_keeps_a_table_with_exactly_half_new_words_and_drops_one_below_half() {
    let grid = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "beta", "gamma", "delta"], &["omega"]],
    );
    let half = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "beta", "epsilon", "zeta"]]);
    let below = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "beta", "gamma", "zeta"]]);
    let mut page_half = printed_cells(&[&grid]);
    page_half[0].push(seg("epsilon zeta", 1.0, 5.0));
    page_half[0][5].y = 41.0;
    page_half[0][5].height = 5.0;
    let mut page_below = printed_cells(&[&grid]);
    page_below[0].push(seg("zeta", 1.0, 5.0));
    page_below[0][5].y = 41.0;
    page_below[0][5].height = 5.0;
    assert_eq!(
        kept_after_dedup(vec![grid.clone(), half], &page_half),
        2,
        "2 of 4 words are new"
    );
    assert_eq!(
        kept_after_dedup(vec![grid, below], &page_below),
        1,
        "1 of 4 words is new"
    );
}

#[test]
fn dedup_drops_a_table_with_four_tenths_new_words() {
    let mut rows: Vec<&[&str]> = vec![&["a1"], &["a2"], &["a3"], &["a4"], &["a5"], &["a6"]];
    rows.extend(std::iter::repeat_n(&[""][..], 20));
    let grid = cell_table(1, (0.0, 0.0, 100.0, 100.0), &rows);
    let four_new = cell_table(
        1,
        (0.0, 40.0, 100.0, 100.0),
        &[&["a1", "a2", "a3", "a4", "a5", "a6", "b1", "b2", "b3", "b4"]],
    );
    let mut page = printed_cells(&[&grid]);
    page[0].push(printed_at("b1 b2 b3 b4", 1.0, 41.0));
    assert_eq!(
        kept_after_dedup(vec![grid, four_new], &page),
        1,
        "4 of 10 words are new, below the half that keeps a table"
    );
}

#[test]
fn dedup_keeps_a_table_whose_cells_join_words_the_page_prints_apart() {
    let joined = cell_table(
        1,
        (0.0, 40.0, 100.0, 100.0),
        &[&["EstimatedIncreases", "ProjectedProjections"]],
    );
    let grid = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[
            &["alpha", "1"],
            &["beta", "2"],
            &["gamma", "3"],
            &["delta", "4"],
            &["epsilon", "5"],
            &["zeta", "6"],
        ],
    );
    let mut page = printed_cells(&[&grid]);
    for (text, x) in [
        ("Estimated", 1.0),
        ("Increases", 11.0),
        ("Projected", 21.0),
        ("Projections", 31.0),
    ] {
        page[0].push(printed_at(text, x, 41.0));
    }
    assert_eq!(
        kept_after_dedup(vec![grid, joined], &page),
        2,
        "the page prints those letters once, and only the joined cells carry them"
    );
}

#[test]
fn dedup_keeps_a_table_whose_short_numeric_words_sit_inside_a_longer_printed_number() {
    let distinct = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["1", "20"]]);
    let mut page = printed_cells(&[&four_row_grid()]);
    page[0].push(printed_at("2019", 500.0, 500.0));
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), distinct], &page),
        2,
        "1 and 20 are not printed: they only occur inside 2019"
    );
}

#[test]
fn dedup_keeps_a_table_whose_word_spans_the_boundary_of_two_unrelated_segments() {
    let distinct = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["bc"]]);
    let mut page = printed_cells(&[&four_row_grid()]);
    page[0].push(printed_at("xab", 500.0, 500.0));
    page[0].push(printed_at("cdy", 520.0, 500.0));
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), distinct], &page),
        2,
        "bc is neither a printed word nor a join of whole printed words"
    );
}

#[test]
fn dedup_drops_a_table_whose_joined_word_is_whole_segments_the_page_prints_outside_every_table() {
    let joined = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["EstimatedIncreases"]]);
    let mut page = printed_cells(&[&four_row_grid()]);
    page[0].push(printed_at("Estimated", 500.0, 500.0));
    page[0].push(printed_at("Increases", 520.0, 500.0));
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), joined], &page),
        1,
        "the page prints the joined word once, outside both boxes, so it is already printed"
    );
}

#[test]
fn dedup_joins_up_to_four_neighbouring_page_words_and_no_more() {
    let page_with = |parts: &[&str]| {
        let mut page = printed_cells(&[&four_row_grid()]);
        for (index, part) in parts.iter().enumerate() {
            page[0].push(printed_at(part, 500.0 + 20.0 * index as f32, 500.0));
        }
        page
    };
    let four = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["QRSTUVWX"]]);
    let page = page_with(&["QR", "ST", "UV", "WX"]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), four], &page),
        1,
        "four neighbouring words spell the cell word"
    );
    let five = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["QRSTUVWXYZ"]]);
    let page = page_with(&["QR", "ST", "UV", "WX", "YZ"]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), five], &page),
        2,
        "five neighbouring words are more than one cell joins"
    );
}

#[test]
fn dedup_drops_a_dropped_table_without_cell_text_because_it_gives_no_evidence() {
    let empty = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&[""]]);
    let page = printed_cells(&[&four_row_grid()]);
    assert_eq!(kept_after_dedup(vec![four_row_grid(), empty], &page), 1);
}

#[test]
fn dedup_compares_rows_when_the_tables_page_is_past_the_extracted_pages() {
    let on_page_two = |cells: &[&[&str]]| cell_table(2, (0.0, 40.0, 100.0, 100.0), cells);
    let grid = cell_table(2, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = printed_cells(&[&four_row_grid()]);
    let shared = on_page_two(&[&["alpha", "1"], &["beta", "2"]]);
    let distinct = on_page_two(&[&["gamma", "3"], &["delta", "4"]]);
    assert_eq!(kept_after_dedup(vec![grid.clone(), shared], &page), 1);
    assert_eq!(kept_after_dedup(vec![grid, distinct], &page), 2);
}

#[test]
fn dedup_keeps_a_table_whose_words_the_page_does_not_print_at_all() {
    let unseen = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let page = printed_cells(&[&four_row_grid()]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), unseen], &page),
        2,
        "a word that no page text matches is new, not already printed"
    );
}

#[test]
fn dedup_drops_a_table_whose_repaired_ligature_words_the_page_prints_with_ligatures() {
    let repaired = cell_table(
        1,
        (0.0, 40.0, 100.0, 100.0),
        &[&["final", "floor"], &["office", "stuff"]],
    );
    let mut page = printed_cells(&[&four_row_grid()]);
    for (text, x) in [
        ("\u{FB01}nal", 1.0),
        ("\u{FB02}oor", 11.0),
        ("o\u{FB03}ce", 21.0),
        ("stu\u{FB00}", 31.0),
    ] {
        page[0].push(printed_at(text, x, 41.0));
    }
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), repaired], &page),
        1,
        "the repaired cells and the ligature segments spell the same words"
    );
}

#[cfg(feature = "layout-detection")]
fn formula_seg(text: &str, x: f32, width: f32, y: f32) -> SegmentData {
    let mut segment = seg(text, x, width);
    segment.y = y;
    segment.baseline_y = y;
    segment
}

#[cfg(feature = "layout-detection")]
fn formula_region() -> LayoutHint {
    LayoutHint {
        class_name: LayoutHintClass::Formula,
        confidence: 0.9,
        left: 140.0,
        bottom: 676.0,
        right: 410.0,
        top: 694.0,
    }
}

/// A display equation that native assembly merged into the sentence around it,
/// with its "where" clause on the same baseline: the equation comes out as its
/// own formula paragraph with a real box, which is what a formula model's answer
/// pairs with, and the text around it stays ordinary paragraphs.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_lines_split_out_of_their_native_paragraph() {
    let mut page = vec![equation_paragraph()];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    let texts: Vec<String> = page.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts,
        [
            "The equations of motion are:",
            "Mq + vCq = f, (8)",
            "where q is the state vector."
        ]
    );
    let formula_flags: Vec<bool> = page.iter().map(|paragraph| paragraph.is_formula).collect();
    assert_eq!(formula_flags, [false, true, false]);
    assert_eq!(page[1].layout_class, Some(LayoutHintClass::Formula));
    assert_eq!(page[1].block_bbox, Some((150.0, 680.0, 400.0, 692.0)));
}

#[cfg(feature = "layout-detection")]
fn equation_paragraph() -> PdfParagraph {
    para(vec![
        line(vec![formula_seg("The equations of motion are:", 72.0, 228.0, 700.0)]),
        line(vec![
            formula_seg("Mq + vCq = f, (8)", 150.0, 250.0, 680.0),
            formula_seg("where", 430.0, 40.0, 680.0),
        ]),
        line(vec![formula_seg("q is the state vector.", 72.0, 200.0, 660.0)]),
    ])
}

/// OCR source spans were computed against the whole paragraph's text and would be
/// dropped from any part of it, so a paragraph carrying them is not split.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_leaves_ocr_sourced_paragraphs_whole() {
    let mut paragraph = equation_paragraph();
    paragraph.ocr_source_spans = vec![crate::types::internal::OcrSourceSpan {
        owner: crate::types::internal::InternalElementId::generate("paragraph", "", None, 0),
        occurrence: 0,
        replacement: None,
        insertion: None,
        panel_order: None,
        source: 0..1,
        destination: 0,
    }];
    let mut page = vec![paragraph];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    assert_eq!(page.len(), 1);
    assert!(!page[0].is_formula);
    assert_eq!(page[0].ocr_source_spans.len(), 1);
}

/// A line whose `y` sits a line height under its baseline is boxed from both, as
/// the layout projection boxes it, so the region it lies in still claims it.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_boxes_lines_from_y_and_baseline() {
    let mut equation = formula_seg("x = a + b", 150.0, 100.0, 680.0);
    equation.y = 668.0;
    let mut page = vec![para(vec![line(vec![equation])])];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    assert!(page[0].is_formula);
    assert_eq!(page[0].block_bbox, Some((150.0, 668.0, 250.0, 692.0)));
}

/// The accepted folio is left alone by the split, as by layout annotation, even
/// when a formula region covers it.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_skips_the_accepted_folio() {
    let mut folio = para(vec![line(vec![formula_seg("12", 150.0, 20.0, 680.0)])]);
    folio.layout_class = Some(LayoutHintClass::PageHeader);
    let accepted_folio = rendering_artifact_bbox(&folio);
    assert!(accepted_folio.is_some());

    let mut unaccepted = vec![folio.clone()];
    split_display_formula_paragraphs(&mut unaccepted, &[formula_region()], None);
    assert!(unaccepted[0].is_formula);

    let mut page = vec![folio];
    split_display_formula_paragraphs(&mut page, &[formula_region()], accepted_folio);
    assert_eq!(page.len(), 1);
    assert!(!page[0].is_formula);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::PageHeader));
}

/// A heading that a formula region happens to cover stays a heading.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_leaves_headings_alone() {
    let mut heading = para(vec![line(vec![formula_seg("2.1 Motion", 150.0, 80.0, 680.0)])]);
    heading.heading_level = Some(2);
    let mut page = vec![heading];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    assert!(!page[0].is_formula);
    assert_eq!(page[0].heading_level, Some(2));
}

/// A formula region over part of a code block does not tear a line out of it.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_leaves_code_blocks_alone() {
    let mut code = para(vec![
        line(vec![formula_seg("let x = a + b;", 150.0, 120.0, 680.0)]),
        line(vec![formula_seg("return x;", 150.0, 80.0, 660.0)]),
    ]);
    code.is_code_block = true;
    let mut page = vec![code];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    assert_eq!(page.len(), 1);
    assert!(!page[0].is_formula);
    assert!(page[0].is_code_block);
}

/// A list item that a formula region overlaps is left whole, so its marker and its
/// list status stay together.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_leaves_list_items_alone() {
    let mut item = para(vec![
        line(vec![formula_seg("\u{2022} x = a + b", 150.0, 120.0, 680.0)]),
        line(vec![formula_seg("for every x.", 150.0, 80.0, 660.0)]),
    ]);
    item.is_list_item = true;
    let mut page = vec![item];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    assert_eq!(page.len(), 1);
    assert!(!page[0].is_formula);
    assert!(page[0].is_list_item);
}

/// A segment with a non-finite position is not matched to a region, which would
/// cut it out as a formula paragraph with a NaN box.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_ignores_non_finite_geometry() {
    let mut page = vec![para(vec![line(vec![formula_seg(
        "garbled",
        f32::NAN,
        f32::NAN,
        680.0,
    )])])];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    assert_eq!(page.len(), 1);
    assert!(!page[0].is_formula);
}

/// A line inside two overlapping formula regions belongs to the one holding more
/// of it, so it does not fold into the equation of the region it barely enters.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_line_takes_the_region_holding_most_of_it() {
    let tall = LayoutHint {
        class_name: LayoutHintClass::Formula,
        confidence: 0.9,
        left: 140.0,
        bottom: 640.0,
        right: 215.0,
        top: 694.0,
    };
    let mut page = vec![
        para(vec![line(vec![formula_seg("x = a + b", 150.0, 100.0, 680.0)])]),
        para(vec![line(vec![formula_seg("y = c", 150.0, 50.0, 650.0)])]),
    ];

    split_display_formula_paragraphs(&mut page, &[tall, formula_region()], None);

    let texts: Vec<String> = page.iter().map(paragraph_segment_text).collect();
    assert_eq!(texts, ["x = a + b", "y = c"]);
    assert!(page.iter().all(|paragraph| paragraph.is_formula));
}

/// Lines of one equation that reading order separated with an unrelated
/// paragraph between them fold back into a single formula paragraph.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_folds_one_region_into_one_paragraph() {
    let mut page = vec![
        para(vec![line(vec![formula_seg("x = a + b", 150.0, 120.0, 684.0)])]),
        para(vec![line(vec![formula_seg("Margin note.", 20.0, 60.0, 600.0)])]),
        para(vec![line(vec![formula_seg("y = c + d", 150.0, 120.0, 678.0)])]),
    ];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    let texts: Vec<String> = page.iter().map(paragraph_segment_text).collect();
    assert_eq!(texts, ["x = a + b y = c + d", "Margin note."]);
    assert!(page[0].is_formula);
}

/// A segment of several words reaching well past a formula region's edge holds
/// prose the region's crop does not, so it stays prose while the rest of its line
/// joins the equation; one that overhangs by less than its font size still joins.
#[cfg(feature = "layout-detection")]
#[test]
fn display_formula_split_keeps_segments_with_words_past_the_region_as_prose() {
    let mut page = vec![
        para(vec![line(vec![formula_seg("x = a + b", 135.0, 100.0, 684.0)])]),
        para(vec![line(vec![
            formula_seg("y = c + d", 150.0, 100.0, 680.0),
            formula_seg(", where d is the drift.", 255.0, 200.0, 680.0),
        ])]),
    ];

    split_display_formula_paragraphs(&mut page, &[formula_region()], None);

    let texts: Vec<String> = page.iter().map(paragraph_segment_text).collect();
    assert_eq!(texts, ["x = a + b y = c + d", ", where d is the drift."]);
    let formula_flags: Vec<bool> = page.iter().map(|paragraph| paragraph.is_formula).collect();
    assert_eq!(formula_flags, [true, false]);
}

#[cfg(feature = "layout-detection")]
fn formula_region_document(split_at_formula_regions: bool) -> crate::types::internal::InternalDocument {
    let mut equation = seg_heuristic("Mq + vCq = f, (8)", 11.0, 686.0);
    equation.x = 60.0;
    equation.width = 150.0;
    let page = vec![
        seg_heuristic("The equations of motion are:", 11.0, 700.0),
        equation,
        seg_heuristic("where q is the state vector.", 11.0, 672.0),
    ];
    let text_region = LayoutHint {
        class_name: LayoutHintClass::Text,
        confidence: 0.99,
        left: 0.0,
        bottom: 660.0,
        right: 612.0,
        top: 720.0,
    };
    let hints = vec![vec![
        text_region,
        LayoutHint {
            class_name: LayoutHintClass::Formula,
            confidence: 0.9,
            left: 50.0,
            bottom: 682.0,
            right: 260.0,
            top: 700.0,
        },
    ]];
    let mut config = issue_3650_config(false, false);
    config.layout_hints = Some(&hints);
    config.split_at_formula_regions = split_at_formula_regions;
    build_document_structure(vec![page], config, NO_TABLE_MODELS).unwrap()
}

/// The split runs in the native pipeline only when a formula model will read the
/// regions; without one the equation stays in its paragraph, as before.
#[cfg(feature = "layout-detection")]
#[test]
fn native_pipeline_splits_at_formula_regions_only_when_asked() {
    use crate::types::internal::ElementKind;

    let formula_texts = |document: &crate::types::internal::InternalDocument| -> Vec<String> {
        document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Formula)
            .map(|element| element.text.clone())
            .collect()
    };
    let split = formula_region_document(true);
    assert_eq!(formula_texts(&split), ["Mq + vCq = f, (8)"]);
    let prose_holds_equation = split
        .elements
        .iter()
        .any(|element| element.kind != ElementKind::Formula && element.text.contains("Mq"));
    assert!(!prose_holds_equation, "got {:?}", split.elements);
    let kept = formula_region_document(false);
    assert!(formula_texts(&kept).is_empty(), "got {:?}", kept.elements);
    assert!(kept.elements.iter().any(|element| element.text.contains("are: Mq")));
}

/// Two stacked fragments of a table on a page whose text is turned by `degrees`, boxes and text in
/// page space as extraction leaves them.
fn turned_fragments(degrees: f32) -> (Vec<crate::types::Table>, Vec<Vec<SegmentData>>) {
    let mut tables = Vec::new();
    let mut segments = Vec::new();
    for (bottom, top, cells) in [
        (90.0, 110.0, [["H1", "H2"], ["H3", "H4"]]),
        (70.0, 89.0, [["a", "b"], ["c", "d"]]),
    ] {
        let rows: Vec<&[&str]> = cells.iter().map(|row| row.as_slice()).collect();
        let mut table = cell_table(1, (100.0, bottom, 300.0, top), &rows);
        let upright = table.bounding_box.expect("fixture box");
        table.bounding_box = Some(crate::pdf::hierarchy::turn_box(&upright, degrees));
        tables.push(table);

        let (sin, cos) = degrees.to_radians().sin_cos();
        let (advance, cross) = (110.0_f32, bottom as f32 + 5.0);
        let mut segment = printed_at("row", advance * cos - cross * sin, advance * sin + cross * cos);
        segment.width = 100.0;
        segment.rotation_degrees = degrees;
        segments.push(segment);
    }
    (tables, vec![segments])
}

#[test]
fn should_stitch_fragments_of_a_turned_table_in_its_reading_order() {
    for degrees in [0.0, 90.0, 180.0, -90.0] {
        let (tables, pages) = turned_fragments(degrees);

        let stitched = stitch_fragmented_tables(&tables, &pages, 0, &[false, false]);

        assert_eq!(stitched.len(), 1, "rotation {degrees}");
        assert_eq!(
            stitched[0].cells,
            [["H1 H3", "H2 H4"], ["a c", "b d"]],
            "rotation {degrees}"
        );
        let expected = crate::pdf::hierarchy::turn_box(
            &crate::types::BoundingBox {
                x0: 100.0,
                y0: 70.0,
                x1: 300.0,
                y1: 110.0,
            },
            degrees,
        );
        let actual = stitched[0].bounding_box.expect("stitched box");
        for (actual, expected) in [
            (actual.x0, expected.x0),
            (actual.y0, expected.y0),
            (actual.x1, expected.x1),
            (actual.y1, expected.y1),
        ] {
            assert!(
                (actual - expected).abs() < 0.01,
                "rotation {degrees}: {actual} != {expected}"
            );
        }
    }
}

#[test]
fn should_keep_the_box_of_an_unmerged_table_on_diagonally_turned_text() {
    let (tables, pages) = turned_fragments(45.0);

    let stitched = stitch_fragmented_tables(&tables[..1], &pages, 0, &[false]);

    assert_eq!(stitched.len(), 1);
    assert_eq!(stitched[0].bounding_box, tables[0].bounding_box);
}

/// Table text leaves no paragraph behind, so the page's segments are the only witness that it is
/// turned.
#[cfg(feature = "layout-detection")]
#[test]
fn should_order_the_tables_of_a_table_only_turned_page_in_reading_order() {
    let first = cell_table(1, (300.0, 280.0, 500.0, 300.0), &[&["first", "table"]]);
    let second = cell_table(1, (300.0, 680.0, 500.0, 700.0), &[&["second", "table", "here"]]);
    let segments = [("first table", 450.0, 295.0), ("second table here", 450.0, 695.0)]
        .map(|(text, x, y)| {
            let mut segment = seg_heuristic(text, 5.0, y);
            segment.x = x;
            segment.width = 100.0;
            segment.height = 5.0;
            segment.rotation_degrees = 180.0;
            segment
        })
        .to_vec();
    let tables = [first, second];
    let mut config = issue_3650_config(false, false);
    config.tables = &tables;

    let document = build_document_structure(vec![segments], config, NO_TABLE_MODELS).unwrap();

    assert!(
        document.elements.iter().all(|element| element.text.is_empty()),
        "got {:?}",
        document.elements
    );
    let emitted: Vec<&str> = document.tables.iter().map(|table| table.cells[0][0].as_str()).collect();
    assert_eq!(emitted, ["first", "second"]);
}

/// Rows of a quarter-turned page: a site number at the margin and, beside it, a station name. A
/// table takes the numbers.
fn turned_rows_cut_by_a_table(is_bold: bool) -> Vec<String> {
    let segment = |text: &str, advance: f32, cross: f32| {
        let mut segment = seg_heuristic(text, 9.0, advance);
        segment.x = -cross;
        segment.width = 6.0 * text.len() as f32;
        segment.rotation_degrees = 90.0;
        segment.is_bold = is_bold;
        segment
    };
    let segments: Vec<SegmentData> = ["Merrimack River", "Ward Brook", "Sewage Brook"]
        .into_iter()
        .zip(["22", "23", "24"])
        .zip([-182.0, -194.0, -206.0])
        .flat_map(|((name, number), cross)| [segment(number, 48.0, cross), segment(name, 110.0, cross)])
        .collect();
    let mut numbers = cell_table(1, (40.0, -215.0, 70.0, -165.0), &[&["22"], &["23"], &["24"]]);
    numbers.bounding_box = numbers
        .bounding_box
        .map(|bbox| crate::pdf::hierarchy::turn_box(&bbox, 90.0));
    let coverage = [super::super::tables::table_coverage(&numbers).expect("coverage")];

    let row_starts = table_cut_row_starts(&segments, &coverage);
    let kept = filter_segments_by_table_bboxes(segments, &coverage);
    assert_eq!(kept.len(), 3, "the table takes the three numbers");
    let mut paragraphs = segments_to_paragraphs(kept, &[], &[], &TextRepairWitnesses::default());
    split_at_table_cut_rows(&mut paragraphs, &row_starts);

    paragraphs
        .iter()
        .map(|paragraph| {
            paragraph
                .lines
                .iter()
                .flat_map(|line| &line.segments)
                .map(|segment| segment.text.as_str())
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .collect()
}

#[test]
fn should_keep_rows_apart_when_a_table_takes_the_first_column_of_a_turned_page() {
    assert_eq!(
        turned_rows_cut_by_a_table(false),
        ["Merrimack River", "Ward Brook", "Sewage Brook"]
    );
}

#[test]
fn should_keep_the_wrapped_bold_lines_of_a_column_head_together() {
    assert_eq!(
        turned_rows_cut_by_a_table(true),
        ["Merrimack River / Ward Brook / Sewage Brook"]
    );
}

#[test]
fn stitching_keeps_the_rows_and_annotations_of_a_multi_row_table() {
    use crate::types::{AnnotationKind, TableCellAnnotation, TextAnnotation};

    let bold = |row, col| TableCellAnnotation {
        row,
        col,
        annotation: TextAnnotation {
            start: 0,
            end: 1,
            kind: AnnotationKind::Bold,
        },
    };
    let mut top = cell_table(
        1,
        (0.0, 90.0, 100.0, 190.0),
        &[&["H1", "H2"], &["a", "1"], &["b", "2"], &["c", "3"]],
    );
    top.has_header = false;
    top.cell_annotations = vec![bold(2, 0)];
    let mut bottom = cell_table(1, (0.0, 67.0, 100.0, 87.0), &[&["d", "4"], &["e", "5"]]);
    bottom.cell_annotations = vec![bold(1, 1)];

    let stitched = stitch_fragmented_tables(&[top, bottom], &[], 0, &[]);

    assert_eq!(stitched.len(), 1);
    assert_eq!(
        stitched[0].cells,
        [["H1", "H2"], ["a", "1"], ["b", "2"], ["c", "3"], ["d", "4"], ["e", "5"]]
    );
    assert_eq!(stitched[0].cell_annotations, [bold(2, 0), bold(5, 1)]);
    assert!(!stitched[0].has_header);
}

#[test]
fn stitching_moves_annotations_into_the_collapsed_cell() {
    use crate::types::{AnnotationKind, TableCellAnnotation, TextAnnotation};

    let bold = |row, col, start, end| TableCellAnnotation {
        row,
        col,
        annotation: TextAnnotation {
            start,
            end,
            kind: AnnotationKind::Bold,
        },
    };
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["Revenue", "Year"]]);
    let mut bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["net", "1"], &[" income", "2"]]);
    bottom.cell_annotations = vec![bold(1, 0, 1, 7)];

    let stitched = stitch_fragmented_tables(&[top, bottom], &[], 0, &[]);

    assert_eq!(stitched[0].cells, [["Revenue", "Year"], ["net income", "1 2"]]);
    assert_eq!(stitched[0].cell_annotations, [bold(1, 0, 4, 10)]);
}

#[test]
fn trailing_recovery_leaves_text_far_below_the_table() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["a", "b"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["c", "d"], &["e", "f"]]);
    let stitch_over = |y: f32| {
        let mut line = printed_at("12 34", 10.0, y);
        line.width = 80.0;
        line.height = 10.0;
        stitch_fragmented_tables(&[top.clone(), bottom.clone()], &[vec![line]], 0, &[])
    };

    let near = stitch_over(50.0);
    assert_eq!(near[0].cells.len(), 3, "control: a row just below continues the table");

    let far = stitch_over(20.0);
    assert_eq!(far[0].cells, [["H1 a", "H2 b"], ["c e", "d f"]]);
    assert_eq!(far[0].bounding_box.map(|bbox| bbox.y0), Some(70.0));
}

#[test]
fn trailing_recovery_keeps_the_rows_of_a_long_band() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["a", "b"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["c", "d"], &["e", "f"]]);
    // One run per cell: a column gap inside one run of this width reads as a word space. ~keep
    let lines: Vec<SegmentData> = [
        ("11", "12", 55.0),
        ("21", "22", 41.0),
        ("31", "32", 27.0),
        ("41", "42", 13.0),
    ]
    .into_iter()
    .flat_map(|(left, right, y)| {
        [(left, 10.0), (right, 70.0)].map(|(text, x)| {
            let mut cell = printed_at(text, x, y);
            cell.width = 20.0;
            cell.height = 10.0;
            cell
        })
    })
    .collect();

    let stitched = stitch_fragmented_tables(&[top, bottom], &[lines], 0, &[]);

    assert_eq!(
        stitched[0].cells[2..],
        [["11", "12"], ["21", "22"], ["31", "32"], ["41", "42"]]
    );
}

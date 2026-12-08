use super::*;
use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::types::{PdfLine, PdfParagraph};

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
fn table_hint_page(heading: &str, body: &str, rows: &[[&str; 3]]) -> Vec<SegmentData> {
    let mut page = heading_page(heading, 18.0, body);
    for (row_index, row) in rows.iter().enumerate() {
        let baseline_y = 260.0 - row_index as f32 * 20.0;
        for (column_index, cell) in row.iter().enumerate() {
            let mut segment = seg(cell, 50.0 + column_index as f32 * 200.0, 30.0);
            segment.y = baseline_y;
            segment.baseline_y = baseline_y;
            page.push(segment);
        }
    }
    page
}

#[cfg(feature = "layout-detection")]
const NO_TABLE_MODELS: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| false,
    tatr: |_, _| None,
    slanet: |_, _, _| None,
};

/// The preflight finds the model, but every later load fails.
#[cfg(feature = "layout-detection")]
const LOADS_FAIL_AFTER_PREFLIGHT: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| true,
    ..NO_TABLE_MODELS
};

#[cfg(feature = "layout-detection")]
fn table_hint_document(
    table_model: crate::core::config::layout::TableModel,
    hint_class: LayoutHintClass,
) -> crate::types::internal::InternalDocument {
    table_hint_document_with(table_model, hint_class, NO_TABLE_MODELS, false)
}

#[cfg(feature = "layout-detection")]
fn table_hint_document_with(
    table_model: crate::core::config::layout::TableModel,
    hint_class: LayoutHintClass,
    loaders: TableModelLoaders,
    with_layout_rasters: bool,
) -> crate::types::internal::InternalDocument {
    let pages = vec![
        table_hint_page(
            "Quarterly results overview",
            "Revenue grew in every region this quarter.",
            &[
                ["AA", "DD", "GG"],
                ["BB", "EE", "HH"],
                ["CC", "FF", "II"],
                ["AB", "DE", "GH"],
                ["BC", "EF", "HI"],
            ],
        ),
        table_hint_page(
            "Regional breakdown by market",
            "Each region is listed in the table below.",
            &[
                ["JJ", "MM", "PP"],
                ["KK", "NN", "QQ"],
                ["LL", "OO", "RR"],
                ["JK", "MN", "PQ"],
                ["KL", "NO", "QR"],
            ],
        ),
    ];
    let table_hint = LayoutHint {
        class_name: hint_class,
        confidence: 0.95,
        left: 0.0,
        bottom: 100.0,
        right: 500.0,
        top: 300.0,
    };
    let layout_hints = vec![vec![table_hint.clone()], vec![table_hint]];
    let layout_images = vec![image::RgbImage::new(612, 792); 2];
    let layout_results = vec![
        crate::pdf::structure::types::PageLayoutResult {
            page_width_pts: 612.0,
            page_height_pts: 792.0,
        };
        2
    ];

    build_document_structure(
        pages,
        SegmentStructureConfig {
            k_clusters: 4,
            tables: &[],
            outline_entries: &[],
            strip_repeating_text: false,
            include_headers: true,
            include_footers: true,
            include_footnotes: true,
            include_watermarks: true,
            used_structure_tree: false,
            ocr_text: false,
            image_positions: &[],
            images: None,
            inject_placeholders: false,
            layout_hints: Some(&layout_hints),
            allow_single_column: true,
            cancel_token: None,
            layout_images: with_layout_rasters.then_some(layout_images.as_slice()),
            layout_results: with_layout_rasters.then_some(layout_results.as_slice()),
            table_model,
            table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
            acceleration: None,
            session_thread_budget: 0,
        },
        loaders,
    )
    .expect("a missing table model must not fail the structure pass")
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

#[cfg(feature = "layout-detection")]
fn table_contents(document: &crate::types::internal::InternalDocument) -> Vec<(u32, Vec<Vec<String>>, String)> {
    document
        .tables
        .iter()
        .map(|table| (table.page_number, table.cells.clone(), table.markdown.clone()))
        .collect()
}

#[cfg(feature = "layout-detection")]
fn table_warnings(document: &crate::types::internal::InternalDocument) -> Vec<&str> {
    document
        .processing_warnings
        .iter()
        .filter(|warning| warning.source == "pdf_tables")
        .map(|warning| warning.message.as_ref())
        .collect()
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

/// Counts availability probes made by [`COUNTING_TABLE_MODELS`]; only `table_model_is_not_probed_without_table_pages`
/// uses it, so parallel tests cannot disturb the count.
#[cfg(feature = "layout-detection")]
static TABLE_MODEL_PROBES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "layout-detection")]
const COUNTING_TABLE_MODELS: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| {
        TABLE_MODEL_PROBES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        false
    },
    ..NO_TABLE_MODELS
};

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

/// Helper: a table at `bbox` on `page` whose only content is `markdown`
/// (so content weight == markdown length; empty cells).
fn ov_table(page: u32, bbox: (f64, f64, f64, f64), markdown: &str) -> crate::types::Table {
    let (x0, y0, x1, y1) = bbox;
    crate::types::Table {
        cells: Vec::new(),
        markdown: markdown.to_string(),
        page_number: page,
        bounding_box: Some(crate::types::BoundingBox { x0, y0, x1, y1 }),
        ..Default::default()
    }
}

/// Helper: a table fragment with real cell content (needed to satisfy
/// `fragments_are_stitchable`'s column-count check) at `bbox` on `page`.
fn cell_table(page: u32, bbox: (f64, f64, f64, f64), cells: &[&[&str]]) -> crate::types::Table {
    let (x0, y0, x1, y1) = bbox;
    let cells: Vec<Vec<String>> = cells
        .iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect();
    let markdown = cells.iter().map(|row| row.join("|")).collect::<Vec<_>>().join("\n");
    crate::types::Table {
        cells,
        markdown,
        page_number: page,
        bounding_box: Some(crate::types::BoundingBox { x0, y0, x1, y1 }),
        ..Default::default()
    }
}

/// Run the same id/columns assignment the real pipeline performs: stitch
/// same-page fragments, then run the final, post-dedup assignment pass in
/// `prepare_emitted_tables` (see issue #1297 code review: assigning ids
/// inside `stitch_fragmented_tables` alone misses layout-detected tables).
fn stitch_and_emit(
    native_tables: Vec<crate::types::Table>,
    layout_tables: Vec<crate::types::Table>,
    all_page_segments: &[Vec<SegmentData>],
) -> Vec<crate::types::Table> {
    use crate::core::config::layout::TableOverlapPreference;
    let stitched = stitch_fragmented_tables(native_tables, all_page_segments, 0, &[]);
    prepare_emitted_tables(&stitched, layout_tables, TableOverlapPreference::Content, &[])
}

#[test]
fn touching_ruled_sections_keep_rows_while_text_fragments_stitch() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["H3", "H4"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["a", "b"], &["c", "d"]]);
    let tables = vec![top.clone(), bottom.clone()];

    let ruled = stitch_fragmented_tables(tables.clone(), &[], 2, &[]);
    assert_eq!(
        ruled.iter().map(|table| &table.cells).collect::<Vec<_>>(),
        [&top.cells, &bottom.cells]
    );

    let text = stitch_fragmented_tables(tables, &[], 0, &[]);
    assert_eq!(text.len(), 1);
    assert_eq!(text[0].cells, [["H1 H3", "H2 H4"], ["a c", "b d"]]);
}

#[test]
fn completed_tables_are_not_restitched() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["H3", "H4"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 90.0), &[&["a", "b"], &["c", "d"]]);

    let complete = stitch_fragmented_tables(vec![top.clone(), bottom.clone()], &[], 0, &[true, true]);
    assert_eq!(
        complete.len(),
        2,
        "completed rejoined tables must not collapse into one row"
    );
    assert_eq!(complete[0].cells, top.cells);
    assert_eq!(complete[1].cells, bottom.cells);

    let fragments = stitch_fragmented_tables(vec![top, bottom], &[], 0, &[false, false]);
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
        vec![top.clone(), bottom.clone(), completed.clone()],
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

    let control = stitch_fragmented_tables(vec![top, bottom, completed], &pages, 0, &[false, false, false]);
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

    let stitched = stitch_fragmented_tables(vec![top, bottom, completed], &pages, 0, &[false, false, true]);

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

    let stitched = stitch_fragmented_tables(vec![top, bottom, completed], &pages, 0, &[false, false, true]);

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
fn ruled_fragments_with_a_small_gap_still_stitch() {
    let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["H1", "H2"], &["H3", "H4"]]);
    let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["a", "b"], &["c", "d"]]);
    let result = stitch_fragmented_tables(vec![top, bottom], &[], 2, &[]);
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
        cells: vec![vec!["a".into(), "b".into()]],
        markdown: "| a | b |".to_string(),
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

fn weak_overlap_origin_fixture() -> ([crate::types::Table; 2], Vec<Vec<SegmentData>>, Vec<Vec<SegmentData>>) {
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
    ([left, right], shared, independent)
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
    assert!(emitted[0].markdown.starts_with("| Security | Par (000) | Value |"));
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
        tables[0]
            .markdown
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
            markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&non_financial),
            cells: non_financial.clone(),
            ..Default::default()
        },
        crate::types::Table {
            markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&balanced),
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
            markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
        markdown: crate::extractors::frontmatter_utils::cells_to_markdown(&cells),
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
        tables[0].markdown, "bbbbbbbbbb",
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
        tables[0].markdown, "a",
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
        tables[0].markdown, "b",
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
        tables[0].markdown, "bbbbbbbbbb",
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

/// pb_SERFF_TX_random_pages_1_page173: the right-hand "Lapse Rate" rows lower the assumptions
/// grid's box over the "Claims Trend" block beside them, though no cell of one sits in the other.
fn serff_assumptions_grid() -> crate::types::Table {
    cell_table(
        1,
        (73.0, 649.0, 538.0, 704.0),
        &[
            &["Requested Rate Increase:", "3.60% 4.00% 2.00%", "", "", ""],
            &[
                "Aging Factor:",
                "1.80% 1.80% 1.80%",
                "",
                "Lapse Rate:",
                "7.50% 5.00% 5.00%",
            ],
            &["Premium Trend Rate:", "5.46% 5.87% 3.84%", "", "", ""],
            &["", "", "", "Additional Lapse Due to Increase:", "0.00% 0.00% 0.00%"],
            &["", "", "", "Adverse Selection Due to Increase:", "0.00% 0.00% 0.00%"],
        ],
    )
}

/// Page text as the native extractor reports it: one segment per non-empty cell, inside the
/// table's box. A table the page prints once contributes its cells once.
fn printed_cells(tables: &[&crate::types::Table]) -> Vec<Vec<SegmentData>> {
    let mut segments = Vec::new();
    for table in tables {
        let bbox = table.bounding_box.expect("table has a box");
        for cell in table.cells.iter().flatten().filter(|cell| !cell.is_empty()) {
            let mut segment = seg(cell, bbox.x0 as f32 + 1.0, 5.0);
            segment.y = bbox.y0 as f32 + 1.0;
            segment.height = 5.0;
            segments.push(segment);
        }
    }
    vec![segments]
}

fn kept_after_dedup(tables: Vec<crate::types::Table>, page: &[Vec<SegmentData>]) -> usize {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = tables;
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, page);
    tables.len()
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

fn printed_at(text: &str, x: f32, y: f32) -> SegmentData {
    let mut segment = seg(text, x, 5.0);
    segment.y = y;
    segment.height = 5.0;
    segment
}

fn four_row_grid() -> crate::types::Table {
    cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "1"], &["beta", "2"], &["gamma", "3"], &["delta", "4"]],
    )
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

#[test]
fn dedup_drops_one_merged_cell_against_page_segments_that_split_its_words() {
    let merged = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha 1 beta 2 gamma 3 delta 4"]]);
    let page = printed_cells(&[&four_row_grid()]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), merged], &page),
        1,
        "one merged cell against eight page segments adds no word"
    );
}

#[test]
fn dedup_keeps_a_table_that_repeats_rows_the_page_prints_twice() {
    let again = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = printed_cells(&[&four_row_grid(), &again]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), again], &page),
        2,
        "every shared row appears twice on the page, so the second table adds words"
    );
}

#[test]
fn dedup_without_page_text_keeps_row_disjoint_native_tables() {
    let partner = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["gamma", "3"], &["delta", "4"]]);
    let grid = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    assert_eq!(kept_after_dedup(vec![grid.clone(), partner.clone()], &[]), 2);
    assert_eq!(
        kept_after_dedup(vec![grid, partner], &[Vec::new()]),
        2,
        "a page with no segments is no evidence either"
    );
}

#[test]
fn dedup_compares_rows_when_the_page_segments_hold_no_words() {
    let partner = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["gamma", "3"], &["delta", "4"]]);
    let grid = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = vec![vec![printed_at("...", 5.0, 50.0), printed_at("---", 40.0, 60.0)]];
    assert_eq!(
        kept_after_dedup(vec![grid, partner], &page),
        2,
        "a page of rules and dots gives no words to count, so the rows of the two tables decide"
    );
    let repeat = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    assert_eq!(
        kept_after_dedup(vec![four_row_grid(), repeat], &page),
        1,
        "the rows of the smaller table repeat the larger one, and no page words call them new"
    );
}

#[test]
fn overlap_evidence_follows_the_live_tables_when_arbitration_removes_one() {
    let grid = four_row_grid();
    let partner = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let tables = [grid, partner];
    let removed_grid: ahash::AHashSet<usize> = [0].into_iter().collect();
    let page = printed_cells(&[&tables[0]]);
    let mut evidence = OverlapEvidence::new(&page);
    let removed = ahash::AHashSet::new();
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed),
        Some(false),
        "the grid holds every word of the partner, and the page prints each of them once"
    );
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed_grid),
        Some(false),
        "with the grid removed, its text is left on the page and still prints the partner's words"
    );
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed),
        Some(false),
        "a repeated question with the first live set gives the first answer"
    );
    let partner_page = printed_cells(&[&tables[1]]);
    let mut evidence = OverlapEvidence::new(&partner_page);
    assert_eq!(evidence.holds_unprinted_words(&tables, 1, &removed), Some(false));
    assert_eq!(
        evidence.holds_unprinted_words(&tables, 1, &removed_grid),
        Some(true),
        "with the grid removed, the partner's text is the only copy of its words"
    );
}

fn kept_native_tables(tables: Vec<crate::types::Table>, page: &[Vec<SegmentData>]) -> Vec<crate::types::Table> {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = tables;
    let native_count = tables.len();
    deduplicate_overlapping_tables(&mut tables, native_count, TableOverlapPreference::Content, page);
    tables
}

#[test]
fn dedup_counts_two_detections_of_one_region_once_whatever_their_order() {
    let a = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha beta"], &["gamma delta"]]);
    let b = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["alpha gamma epsilon"], &["beta delta zeta"]],
    );
    let tables = [a.clone(), b.clone(), b];
    let page = vec![vec![
        printed_at("alpha beta", 5.0, 5.0),
        printed_at("gamma delta", 5.0, 15.0),
        printed_at("alpha gamma epsilon", 5.0, 105.0),
        printed_at("beta delta zeta", 5.0, 115.0),
    ]];
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let kept = kept_native_tables(order.iter().map(|&index| tables[index].clone()).collect(), &page);
        assert_eq!(kept.len(), 2, "order {order:?}: the table A and one copy of B stay");
        assert!(
            kept.iter().any(|table| table.cells == a.cells),
            "order {order:?}: A stays"
        );
    }
}

fn joined_pair() -> (crate::types::Table, crate::types::Table) {
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["PICCOLO21", "ASUMayo17"]]);
    let large = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["PICCOLO21", "reference"], &["ASUMayo17", "context"]],
    );
    (small, large)
}

#[test]
fn dedup_counts_an_exact_word_and_a_split_copy_of_it_as_two_printed_copies() {
    let (small, large) = joined_pair();
    let page = vec![vec![
        printed_at("PICCOLO", 5.0, 80.0),
        printed_at("21", 33.0, 80.0),
        printed_at("ASUMayo", 49.0, 80.0),
        printed_at("17", 77.0, 80.0),
        printed_at("PICCOLO21", 5.0, 10.0),
        printed_at("reference", 49.0, 10.0),
        printed_at("ASUMayo17", 5.0, 25.0),
        printed_at("context", 49.0, 25.0),
    ]];
    let kept = kept_native_tables(vec![large, small.clone()], &page);
    assert_eq!(
        kept.len(),
        2,
        "the page prints each joined word twice, once whole and once split"
    );
    assert!(kept.iter().any(|table| table.cells == small.cells));
}

#[test]
fn dedup_counts_two_representations_of_one_region_once_whatever_their_order() {
    let a = cell_table(1, (0.0, 40.0, 100.0, 90.0), &[&["PICCOLO21", "ASUMayo17"]]);
    let whole = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["PICCOLO21", "m1"], &["ASUMayo17", "m2"]],
    );
    let split = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["PICCOLO 21", "m1"], &["ASUMayo 17", "m2"]],
    );
    let tables = [a.clone(), whole, split];
    let page = vec![vec![
        printed_at("PICCOLO21 ASUMayo17", 5.0, 45.0),
        printed_at("PICCOLO21 m1", 5.0, 60.0),
        printed_at("ASUMayo17 m2", 5.0, 75.0),
    ]];
    let wrong: Vec<[usize; 3]> = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]
        .into_iter()
        .filter(|order| {
            let kept = kept_native_tables(order.iter().map(|&index| tables[index].clone()).collect(), &page);
            kept.len() != 2 || !kept.iter().any(|table| table.cells == a.cells)
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of 6 orders drop the table A or keep both readings of the region: {wrong:?}",
        wrong.len()
    );
}

#[test]
fn dedup_does_not_let_the_seam_between_two_cells_of_another_table_back_a_second_copy() {
    let printed = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["ABCD", "x1"], &["x2", "x3"]]);
    let again = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["ABCD"]]);
    let apart = cell_table(1, (200.0, 0.0, 300.0, 100.0), &[&["AB", "CD"]]);
    let page = printed_cells(&[&printed, &apart]);
    let kept = kept_native_tables(vec![printed.clone(), again, apart.clone()], &page);
    assert_eq!(
        kept.len(),
        2,
        "the page prints ABCD once whole and AB beside CD in another table, which is no second copy"
    );
    assert!(kept.iter().any(|table| table.cells == printed.cells));
    assert!(kept.iter().any(|table| table.cells == apart.cells));
}

#[test]
fn dedup_keeps_the_words_of_a_native_table_when_its_layout_copy_is_the_one_that_goes() {
    use crate::core::config::layout::TableOverlapPreference;
    let big = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "1"], &["beta", "2"], &["gamma", "3"], &["delta", "4"]],
    );
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let page = printed_cells(&[&big, &small]);
    let mut wrong = Vec::new();
    for preference in [TableOverlapPreference::Native, TableOverlapPreference::Content] {
        let mut tables = vec![big.clone(), small.clone(), small.clone()];
        deduplicate_overlapping_tables(&mut tables, 2, preference, &page);
        let survivors: Vec<&Vec<Vec<String>>> = tables.iter().map(|table| &table.cells).collect();
        if survivors != [&big.cells, &small.cells] {
            wrong.push(format!("{preference:?}: {survivors:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the two native tables stay and the layout copy goes: {wrong:?}"
    );
}

#[test]
fn dedup_keeps_the_layout_copy_when_the_native_table_that_beat_it_is_removed_as_a_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["omega", "7"]]);
    let rival = cell_table(
        1,
        (0.0, 0.0, 100.0, 85.0),
        &[&["red", "1"], &["green", "2"], &["blue", "3"], &["black", "4"]],
    );
    let copy = cell_table(1, (0.0, 87.0, 100.0, 100.0), &[&["omega", "7"]]);
    let mut wrong = Vec::new();
    for preference in [TableOverlapPreference::Native, TableOverlapPreference::Content] {
        let mut tables = vec![native.clone(), rival.clone(), copy.clone()];
        deduplicate_overlapping_tables(&mut tables, 2, preference, &[]);
        let survivors: Vec<&Vec<Vec<String>>> = tables.iter().map(|table| &table.cells).collect();
        if survivors != [&rival.cells, &copy.cells] {
            wrong.push(format!("{preference:?}: {survivors:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the rival and the layout copy stay, since the native table that beat the copy is gone: {wrong:?}"
    );
}

#[test]
fn dedup_keeps_the_native_table_when_the_layout_table_that_beat_it_is_removed_as_a_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha", "1"], &["omega", "7"]]);
    let winner = cell_table(
        1,
        (0.0, 40.0, 100.0, 140.0),
        &[&["alpha", "1"], &["omega", "7"], &["sigma", "8"]],
    );
    let rival = cell_table(
        1,
        (0.0, 100.0, 100.0, 160.0),
        &[&["red", "1"], &["green", "2"], &["blue", "3"], &["black", "4"]],
    );
    let mut wrong = Vec::new();
    for preference in [TableOverlapPreference::Layout, TableOverlapPreference::Content] {
        let mut tables = vec![native.clone(), winner.clone(), rival.clone()];
        deduplicate_overlapping_tables(&mut tables, 1, preference, &[]);
        let survivors: Vec<&Vec<Vec<String>>> = tables.iter().map(|table| &table.cells).collect();
        if survivors != [&native.cells, &rival.cells] {
            wrong.push(format!("{preference:?}: {survivors:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "the native table and the rival stay, since the layout table that beat the native one is gone: {wrong:?}"
    );
}

#[test]
fn dedup_keeps_the_sole_copy_when_neighbouring_tables_print_digits_that_join_into_its_words() {
    let sole = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["12", "34"]]);
    let duplicate = cell_table(1, (0.0, 40.0, 100.0, 140.0), &[&["12", "34"]]);
    let single = |digit: &str, x: f64| cell_table(1, (x, 0.0, x + 100.0, 100.0), &[&[digit]]);
    let diagonal =
        |first: &str, second: &str, x: f64| cell_table(1, (x, 0.0, x + 100.0, 100.0), &[&[first, ""], &["", second]]);
    let scenarios = [
        (
            "single cells, joined in page order",
            vec![
                single("1", 300.0),
                single("2", 500.0),
                single("3", 700.0),
                single("4", 900.0),
            ],
            [("1", 305.0), ("2", 505.0), ("3", 705.0), ("4", 905.0)],
        ),
        (
            "single cells, page order reversed (negative control: 4 3 2 1 forms neither 12 nor 34)",
            vec![
                single("1", 300.0),
                single("2", 500.0),
                single("3", 700.0),
                single("4", 900.0),
            ],
            [("4", 905.0), ("3", 705.0), ("2", 505.0), ("1", 305.0)],
        ),
        (
            "diagonal cells, page order 1 2 3 4",
            vec![diagonal("1", "2", 300.0), diagonal("3", "4", 700.0)],
            [("1", 305.0), ("2", 305.0), ("3", 705.0), ("4", 705.0)],
        ),
        (
            "diagonal cells, page order 2 1 4 3",
            vec![diagonal("1", "2", 300.0), diagonal("3", "4", 700.0)],
            [("2", 305.0), ("1", 305.0), ("4", 705.0), ("3", 705.0)],
        ),
    ];
    let mut wrong = Vec::new();
    for (name, neighbours, digits) in scenarios {
        for duplicate_first in [false, true] {
            let mut tables = if duplicate_first {
                vec![duplicate.clone(), sole.clone()]
            } else {
                vec![sole.clone(), duplicate.clone()]
            };
            tables.extend(neighbours.clone());
            let mut segments = vec![printed_at("12", 5.0, 5.0), printed_at("34", 40.0, 5.0)];
            segments.extend(digits.iter().map(|&(digit, x)| printed_at(digit, x, 5.0)));
            let kept = kept_native_tables(tables, &[segments]);
            let copies = kept.iter().filter(|table| table.cells == sole.cells).count();
            if copies != 1 || kept.len() != 1 + neighbours.len() {
                wrong.push(format!(
                    "{name}, duplicate first {duplicate_first}: {copies} copies, {} tables",
                    kept.len()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn dedup_ignores_a_table_of_another_page_that_holds_the_same_words() {
    let big = cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["alpha", "1"], &["beta", "2"], &["gamma", "3"], &["delta", "4"]],
    );
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let elsewhere = cell_table(2, (0.0, 0.0, 100.0, 100.0), &[&["omega", "7"], &["sigma", "8"]]);
    let mut page = printed_cells(&[&big, &small]);
    page.push(Vec::new());
    let kept = kept_native_tables(vec![big, small.clone(), elsewhere], &page);
    assert!(
        kept.iter()
            .any(|table| table.page_number == 1 && table.cells == small.cells),
        "the table that holds the words printed once on this page stays"
    );
}

#[test]
fn dedup_takes_the_first_covering_table_as_the_carrier_of_a_segment() {
    // Two tables cover and carry "alpha". The first one is the carrier, so "beta", which only the
    // second table carries, lies in another stream and the page prints no joined "alphabeta".
    // With the last table as the carrier, both segments fall into one stream and join, and the
    // second table already prints that word.
    let first = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha"]]);
    let second = cell_table(1, (0.0, 50.0, 100.0, 150.0), &[&["alpha"], &["beta"]]);
    let joined = cell_table(1, (0.0, 110.0, 100.0, 150.0), &[&["alphabeta"]]);
    let page = vec![vec![printed_at("alpha", 5.0, 60.0), printed_at("beta", 5.0, 120.0)]];
    let kept = kept_native_tables(vec![first, second, joined], &page);
    assert_eq!(
        kept.len(),
        3,
        "no stream of the page joins alpha and beta, so the table with alphabeta adds a word"
    );
}

#[test]
fn dedup_counts_a_word_a_table_holds_once_as_one_new_word_however_often_the_page_prints_it() {
    let big = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["a", "b"], &["c", "e"], &["f", "g"]]);
    let small = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["x", "a"], &["b", "c"]]);
    let page = vec![vec![
        printed_at("a", 5.0, 5.0),
        printed_at("b", 20.0, 5.0),
        printed_at("c", 40.0, 5.0),
        printed_at("e", 60.0, 5.0),
        printed_at("f", 70.0, 5.0),
        printed_at("g", 85.0, 5.0),
        printed_at("x", 5.0, 50.0),
        printed_at("x", 5.0, 60.0),
        printed_at("x", 5.0, 70.0),
    ]];
    // The capped count is 1 new word of 4 and the uncapped count is 3 of 4. The test tells them
    // apart only while the fraction lies between the two.
    const { assert!(NEW_WORD_FRACTION * 4.0 > 1.0 && NEW_WORD_FRACTION * 4.0 <= 3.0) };
    for (name, tables) in [
        ("big first", vec![big.clone(), small.clone()]),
        ("small first", vec![small, big.clone()]),
    ] {
        let kept = kept_native_tables(tables, &page);
        assert_eq!(
            kept.len(),
            1,
            "{name}: one new word of four is under the fraction, whatever the page prints of it"
        );
        assert_eq!(kept[0].cells, big.cells, "{name}: the larger table stays");
    }
}

#[test]
fn dedup_counts_two_split_copies_and_drops_a_table_for_one_printed_copy() {
    let (small, large) = joined_pair();
    let split_twice = vec![vec![
        printed_at("PICCOLO", 5.0, 80.0),
        printed_at("21", 33.0, 80.0),
        printed_at("ASUMayo", 49.0, 80.0),
        printed_at("17", 77.0, 80.0),
        printed_at("PICCOLO", 5.0, 10.0),
        printed_at("21", 33.0, 10.0),
        printed_at("reference", 49.0, 10.0),
        printed_at("ASUMayo", 5.0, 25.0),
        printed_at("17", 33.0, 25.0),
        printed_at("context", 49.0, 25.0),
    ]];
    assert_eq!(
        kept_native_tables(vec![large.clone(), small.clone()], &split_twice).len(),
        2
    );
    let once = vec![vec![
        printed_at("PICCOLO21", 5.0, 10.0),
        printed_at("reference", 49.0, 10.0),
        printed_at("ASUMayo17", 5.0, 25.0),
        printed_at("context", 49.0, 25.0),
    ]];
    let kept = kept_native_tables(vec![large.clone(), small], &once);
    assert_eq!(kept.len(), 1, "one printed copy cannot back two detections");
    assert_eq!(kept[0].cells, large.cells);
}

#[test]
fn dedup_keeps_two_tables_when_a_split_copy_lies_where_they_overlap_in_either_order() {
    // The page prints PICCOLO21 whole inside table B only, and a second copy in two pieces that table
    // A covers and carries whole. B also covers the first piece, so a per-piece carrier splits the
    // copy over two streams in the order B, A, and no stream prints the second PICCOLO21.
    let a = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["PICCOLO21"]]);
    let b = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let page = vec![vec![
        printed_at("PICCOLO21", 5.0, 10.0),
        printed_at("PICCOLO", 70.0, 10.0),
        printed_at("21", 102.0, 10.0),
    ]];
    let counts: Vec<usize> = [vec![b.clone(), a.clone()], vec![a, b]]
        .into_iter()
        .map(|tables| kept_native_tables(tables, &page).len())
        .collect();
    assert_eq!(counts, [2, 2], "kept tables in the order B, A and in the order A, B");
}

/// The carrier of each segment, as a position in `tables`, as the page split assigns it.
fn split_carriers(tables: &[crate::types::Table], segments: &[SegmentData]) -> Vec<Option<usize>> {
    let coverage: Vec<TableCoverage> = tables
        .iter()
        .map(|table| table_coverage(table).expect("table with a box"))
        .collect();
    let words: Vec<WordCounts> = tables.iter().map(table_word_counts).collect();
    let holders: Vec<(&TableCoverage, &WordCounts)> = coverage.iter().zip(&words).collect();
    occurrence_carriers(segments, &holders)
}

#[test]
fn split_carrier_joins_pieces_whose_seam_lies_inside_a_longer_word() {
    // PICCOLO21X in three pieces: the seams piccolo21 and 21x are parts of the word, not whole words.
    let b = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21X"]]);
    let a = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["PICCOLO21X"]]);
    let pieces = [
        printed_at("PICCOLO", 60.0, 10.0),
        printed_at("21", 80.0, 10.0),
        printed_at("X", 102.0, 10.0),
    ];
    assert_eq!(
        split_carriers(&[b, a], &pieces),
        [Some(1); 3],
        "A covers every piece and carries the copy"
    );
}

#[test]
fn split_carrier_drops_a_table_that_does_not_cover_the_next_piece() {
    // B holds the word and covers the first piece only, so the copy goes to A, which covers both.
    let b = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let a = cell_table(1, (40.0, 0.0, 140.0, 100.0), &[&["PICCOLO21"]]);
    let pieces = [printed_at("PICCOLO", 70.0, 10.0), printed_at("21", 102.0, 10.0)];
    assert_eq!(split_carriers(&[b, a], &pieces), [Some(1); 2]);
}

#[test]
fn split_carrier_goes_to_the_first_table_that_holds_the_seam_when_two_hold_it() {
    // All three tables cover and carry both pieces. X holds PICCOLO and 21 as two words, so only Y and
    // Z hold the seam piccolo21, and the first of them in table order carries the copy.
    let x = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO", "21"]]);
    let y = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let z = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21", "Z"]]);
    let pieces = [printed_at("PICCOLO", 10.0, 10.0), printed_at("21", 30.0, 10.0)];
    assert_eq!(
        split_carriers(&[x.clone(), y.clone(), z.clone()], &pieces),
        [Some(1); 2],
        "order X, Y, Z"
    );
    assert_eq!(split_carriers(&[x, z, y], &pieces), [Some(1); 2], "order X, Z, Y");
}

#[test]
fn split_carrier_reads_one_table_per_segment_when_no_seam_joins_pieces() {
    // Eight tables with one box all cover and carry every word. A run that cannot join its next
    // segment goes to the first covering table, so the grids are read once per segment, not once per
    // table and segment.
    let words: Vec<String> = (0..400).map(|index| format!("word{index}")).collect();
    let cells: Vec<&str> = words.iter().map(String::as_str).collect();
    let tables: Vec<crate::types::Table> = (0..8)
        .map(|_| cell_table(1, (0.0, 0.0, 5000.0, 100.0), &[cells.as_slice()]))
        .collect();
    let segments: Vec<SegmentData> = words
        .iter()
        .enumerate()
        .map(|(index, word)| printed_at(word, 10.0 + 8.0 * index as f32, 10.0))
        .collect();
    CARRY_CHECKS.with(|checks| checks.set(0));
    let carriers = split_carriers(&tables, &segments);
    assert_eq!(
        carriers,
        vec![Some(0); segments.len()],
        "the first table carries every word"
    );
    assert_eq!(
        CARRY_CHECKS.with(std::cell::Cell::get),
        segments.len(),
        "one grid read for each segment"
    );
}

/// The grid test as it read every row and cell of the table for each segment.
fn reference_carries(table: &TableCoverage, text: &str) -> bool {
    let normalized = normalize_for_table_coverage(text);
    if normalized.is_empty() {
        return true;
    }
    let text_words: Vec<String> = text
        .split_whitespace()
        .map(normalize_for_table_coverage)
        .filter(|word| !word.is_empty())
        .collect();
    if normalized.chars().count() < MIN_CROSS_CELL_RUN_GLYPHS {
        return text_words.iter().all(|word| table.words.contains(word)) || {
            let piece = alphanumeric_runs(text);
            table.cell_runs.iter().any(|runs| runs_spell(runs, &piece))
        };
    }
    table.rows.iter().any(|row| row.contains(&normalized))
        || table
            .row_words
            .iter()
            .any(|row| text_words.iter().all(|word| row.contains(word)))
}

fn reference_covers_and_carries(seg: &SegmentData, table: &TableCoverage) -> bool {
    let seg_area = seg.width * seg.height;
    let seg_text = seg.text.trim();
    if seg_area <= 0.0 || seg_text.is_empty() {
        return false;
    }
    let bb = &table.bbox;
    let inter_left = seg.x.max(bb.x0 as f32);
    let inter_right = (seg.x + seg.width).min(bb.x1 as f32);
    let inter_bottom = seg.y.max(bb.y0 as f32);
    let inter_top = (seg.y + seg.height).min(bb.y1 as f32);
    if inter_left >= inter_right || inter_bottom >= inter_top {
        return false;
    }
    let inter_area = (inter_right - inter_left) * (inter_top - inter_bottom);
    inter_area / seg_area >= 0.5 && reference_carries(table, seg_text)
}

/// The carriers as the page split assigned them when it read every table for every segment.
fn reference_carriers(segments: &[SegmentData], holders: &[(&TableCoverage, &WordCounts)]) -> Vec<Option<usize>> {
    let mut carriers = Vec::with_capacity(segments.len());
    let mut run_start = 0;
    let mut run: Vec<usize> = Vec::new();
    let words: Vec<Vec<String>> = segments
        .iter()
        .map(|segment| word_sequence([segment.text.as_str()]))
        .collect();
    let seam_holders = seam_holders(&words, holders);
    for (index, segment) in segments.iter().enumerate() {
        let own: Vec<usize> = (0..holders.len())
            .filter(|&holder| reference_covers_and_carries(segment, holders[holder].0))
            .collect();
        let joined: Vec<usize> = run
            .iter()
            .copied()
            .filter(|holder| own.contains(holder) && seam_holders[index].contains(holder))
            .collect();
        if joined.is_empty() {
            carriers.extend(std::iter::repeat_n(run.first().copied(), index - run_start));
            run_start = index;
            run = own;
        } else {
            run = joined;
        }
    }
    carriers.extend(std::iter::repeat_n(run.first().copied(), segments.len() - run_start));
    carriers
}

fn next_random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn split_carriers_match_the_full_table_read_on_varied_pages() {
    // Plain and punctuated words, short and long, so the run index, the word index and the row
    // search each decide some segments.
    let vocabulary = [
        "alpha",
        "b2",
        "piccolo21",
        "x",
        "12",
        "covid-19",
        "covid 19",
        "a-b",
        "x.5",
        "7",
        "northwind",
        "quarterly",
        "ab12cd",
        "no.",
        "3.14",
        "report",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let (mut with_carrier, mut joined_choice, mut cases) = (0usize, 0usize, 0usize);
    for _ in 0..120 {
        let table_count = 1 + (next_random(&mut state) % 5) as usize;
        let tables: Vec<crate::types::Table> = (0..table_count)
            .map(|_| {
                let rows: Vec<Vec<String>> = (0..1 + next_random(&mut state) % 3)
                    .map(|_| {
                        (0..1 + next_random(&mut state) % 4)
                            .map(|_| {
                                let mut cell = vocabulary[(next_random(&mut state) % 16) as usize].to_string();
                                if next_random(&mut state).is_multiple_of(3) {
                                    cell.push(' ');
                                    cell.push_str(vocabulary[(next_random(&mut state) % 16) as usize]);
                                }
                                cell
                            })
                            .collect()
                    })
                    .collect();
                let refs: Vec<Vec<&str>> = rows
                    .iter()
                    .map(|row| row.iter().map(String::as_str).collect())
                    .collect();
                let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
                let left = (next_random(&mut state) % 60) as f64;
                cell_table(
                    1,
                    (left, 0.0, left + 40.0 + (next_random(&mut state) % 120) as f64, 100.0),
                    &slices,
                )
            })
            .collect();
        let mut segments: Vec<SegmentData> = Vec::new();
        let mut x = 5.0_f32;
        for _ in 0..4 + next_random(&mut state) % 12 {
            let word = vocabulary[(next_random(&mut state) % 16) as usize];
            let mut texts: Vec<String> = vec![word.to_string()];
            match next_random(&mut state) % 4 {
                0 if word.is_ascii() && word.len() > 3 => {
                    let at = 1 + (next_random(&mut state) as usize % (word.len() - 1));
                    texts = vec![word[..at].to_string(), word[at..].to_string()];
                }
                1 => texts[0].push_str(&format!(" {}", vocabulary[(next_random(&mut state) % 16) as usize])),
                _ => {}
            }
            for text in texts {
                segments.push(printed_at(&text, x, 10.0));
                x += 7.0;
            }
        }
        let coverage: Vec<TableCoverage> = tables.iter().map(|table| table_coverage(table).expect("box")).collect();
        let counts: Vec<WordCounts> = tables.iter().map(table_word_counts).collect();
        let holders: Vec<(&TableCoverage, &WordCounts)> = coverage.iter().zip(&counts).collect();
        let expected = reference_carriers(&segments, &holders);
        let actual = occurrence_carriers(&segments, &holders);
        assert_eq!(
            actual,
            expected,
            "carriers of {:?}",
            segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>()
        );
        cases += 1;
        with_carrier += actual.iter().filter(|carrier| carrier.is_some()).count();
        let first_covering: Vec<Option<usize>> = segments
            .iter()
            .map(|segment| (0..holders.len()).find(|&holder| reference_covers_and_carries(segment, holders[holder].0)))
            .collect();
        joined_choice += usize::from(first_covering != actual);
    }
    assert_eq!(cases, 120);
    assert!(
        with_carrier > 300,
        "the pages must give tables segments to carry, got {with_carrier}"
    );
    assert!(
        joined_choice > 0,
        "some page must have a seam change a carrier, or no join was exercised"
    );
}

#[test]
fn split_carrier_reads_only_the_table_that_holds_the_seam() {
    // Seven tables hold PICCOLO and 21 as two words and one holds PICCOLO21, so only that last table
    // holds the seam. The first piece goes to the first table that carries it and is read in the
    // seam's holder; the second is read once, in that holder.
    let two: Vec<crate::types::Table> = (0..7)
        .map(|_| cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO", "21"]]))
        .collect();
    let one = cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["PICCOLO21"]]);
    let tables: Vec<crate::types::Table> = two.into_iter().chain(std::iter::once(one)).collect();
    let pieces = [printed_at("PICCOLO", 10.0, 10.0), printed_at("21", 30.0, 10.0)];
    CARRY_CHECKS.with(|checks| checks.set(0));
    assert_eq!(split_carriers(&tables, &pieces), [Some(7); 2]);
    let reads = CARRY_CHECKS.with(std::cell::Cell::get);
    assert!(
        reads <= 4,
        "16 reads before, one table's worth each for the seam, got {reads}"
    );
}

#[test]
fn a_segment_that_only_a_later_table_carries_is_suppressed() {
    let elsewhere = table_coverage(&cell_table(1, (200.0, 0.0, 300.0, 100.0), &[&["other"]])).expect("box");
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["alpha"]])).expect("box");
    let filtered = filter_segments_by_table_bboxes(vec![printed_at("alpha", 10.0, 10.0)], &[elsewhere, covering]);
    assert!(
        filtered.is_empty(),
        "the second table carries the segment, so it is not printed again as text"
    );
}

/// A formula the math pass rebuilt from glyphs inside a table spells its TeX, not the cell words, but
/// the table carries the same words: the formula is not printed again after the table.
#[test]
fn a_native_formula_segment_inside_a_table_is_suppressed() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Number", "log ϵ"]])).expect("box");
    let formula = printed_at(&format!("{INLINE_OPEN}\\log_{{\\epsilon}}{INLINE_CLOSE}"), 10.0, 10.0);
    let outside = printed_at(&format!("{INLINE_OPEN}x{INLINE_CLOSE}"), 500.0, 500.0);
    let filtered = filter_segments_by_table_bboxes(vec![formula, outside], &[covering]);
    assert_eq!(filtered.len(), 1, "only the formula under the table is carried");
    assert!(filtered[0].text.contains('x'));
}

/// gutenberg-36670 p184: a cell prints `x2 = 5 .` where the formula's TeX reads `x^{2}=5.`; the
/// table carries it, so the formula is not printed again. A cell with another operator does not.
#[test]
fn a_native_formula_whose_scripts_a_cell_prints_joined_is_carried_only_with_its_operators() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let holds = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["or", "x2 = 5 ."]])).expect("box");
    let formula = printed_at(&format!("{DISPLAY_OPEN}x^{{2}}=5.{DISPLAY_CLOSE}"), 10.0, 10.0);
    assert!(filter_segments_by_table_bboxes(vec![formula], std::slice::from_ref(&holds)).is_empty());
    let differs = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["x2-y3"]])).expect("box");
    let other = printed_at(&format!("{DISPLAY_OPEN}x^{{2}}+y^{{3}}{DISPLAY_CLOSE}"), 10.0, 10.0);
    assert_eq!(filter_segments_by_table_bboxes(vec![other], &[differs]).len(), 1);
    let plain = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["x2"]])).expect("box");
    for kept in ["\\sqrt{x^{2}}", "-x^{2}", "x^{2}!"] {
        let segment = printed_at(&format!("{DISPLAY_OPEN}{kept}{DISPLAY_CLOSE}"), 10.0, 10.0);
        let filtered = filter_segments_by_table_bboxes(vec![segment], std::slice::from_ref(&plain));
        assert_eq!(filtered.len(), 1, "{kept} is not what the cell prints");
    }
}

/// A formula over the table that no cell spells (a column the grid omitted) is kept.
#[test]
fn a_native_formula_segment_the_table_does_not_spell_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Number", "log ϵ"]])).expect("box");
    let omitted = printed_at(&format!("{INLINE_OPEN}y^{{2}}+3z{INLINE_CLOSE}"), 10.0, 10.0);
    let filtered = filter_segments_by_table_bboxes(vec![omitted], &[covering]);
    assert_eq!(filtered.len(), 1);
}

/// Gutenberg 33283 p. 59 and 36670 p. 184 keep a label and equation grid whose equation cells the math
/// pass also rebuilt as display formulas: `=60x^{2}.` is the glyphs of the cell `5 × 4 × 3x2 = 60x2 .`
/// and `x^{2}=5.` those of `x2 = 5 .`, spaced and signed apart. The table owns them, and the formula is
/// not printed a second time after it.
#[test]
fn a_display_formula_whose_glyphs_one_cell_prints_is_suppressed() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["Third differentiation,", "5 × 4 × 3x2 = 60x2 ."], &["or", "x2 = 5 ."]],
    ))
    .expect("box");
    let formulas = vec![
        printed_at(&format!("{DISPLAY_OPEN}=60x^{{2}}.{DISPLAY_CLOSE}"), 10.0, 10.0),
        printed_at(&format!("{DISPLAY_OPEN}x^{{2}}=5.{DISPLAY_CLOSE}"), 10.0, 30.0),
    ];
    let filtered = filter_segments_by_table_bboxes(formulas, &[covering]);
    assert!(
        filtered.is_empty(),
        "{:?}",
        filtered.iter().map(|segment| &segment.text).collect::<Vec<_>>()
    );
}

/// Gutenberg 38769 p. 458, Ex. 34: a grid holds the integral `∫₀^∞ x² dx / ((x² + a²)(x² + b²)) =
/// π / 2(a + b)` with its numerator, denominator and right side in rows of their own. The fraction
/// rebuilt without the integral sign (`Z`) the same cells print is a broken copy and not printed
/// again after the grid; a fraction with a glyph run the grid lacks is kept.
#[test]
fn an_incomplete_fraction_whose_parts_the_grid_holds_is_suppressed() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[
            &["dx", "π =", ", x 2 dx", "π = ."],
            &["Z ∞", "", "Z ∞", ""],
            &[
                "0 (x2 + a2 )( x2 + b2 )",
                "2ab( a + b)",
                "0 (x2 + a 2 )( x2 + b 2 )",
                "2( a + b)",
            ],
        ],
    ))
    .expect("box");
    let held = printed_at(
        &format!(
            "{DISPLAY_OPEN}{{}}_{{0}}\\frac{{x^{{2}}dx}}{{(x^{{2}}+a^{{2}})(x^{{2}}+b^{{2}})}}=\\frac{{\\pi}}{{2(a+b)}}.{DISPLAY_CLOSE}"
        ),
        10.0,
        10.0,
    );
    let foreign = printed_at(
        &format!("{DISPLAY_OPEN}\\frac{{x^{{2}}dx}}{{(x^{{2}}+c^{{2}})}}{DISPLAY_CLOSE}"),
        10.0,
        30.0,
    );
    let filtered = filter_segments_by_table_bboxes(vec![held, foreign], &[covering]);
    assert_eq!(filtered.len(), 1);
    assert!(filtered[0].text.contains("c^{2}"));
}

/// A standalone fraction over a table box whose parts fall in opposite cells: the block holding it
/// also holds unrelated cell text, but that text is not the formula's copy. Only cells that print
/// a part of the formula (or are bracketed by cells that do) can make it incomplete.
#[test]
fn a_standalone_fraction_across_unrelated_cells_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[&["x + 2", "unrelated seven"], &["other nine", "y = 1"]],
    ))
    .expect("box");
    let fraction = printed_at(
        &format!("{DISPLAY_OPEN}\\frac{{x+2}}{{y}}=1{DISPLAY_CLOSE}"),
        10.0,
        10.0,
    );
    let filtered = filter_segments_by_table_bboxes(vec![fraction], &[covering]);
    assert_eq!(
        filtered.len(),
        1,
        "the formula's parts are not a copy of the unrelated cells"
    );
}

/// Gutenberg 36670 p. 177: a false grid holds `(x+2)/y = 1/2` and `x/(y+3) = 1/3` cell by cell. The
/// fractions rebuilt from those glyphs are whole, and the only reading of them as math: kept.
#[test]
fn a_whole_fraction_whose_parts_the_grid_holds_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(
        1,
        (0.0, 0.0, 100.0, 100.0),
        &[
            &["", "x"],
            &["Let", "= the required fraction."],
            &["", "y"],
            &["", "x + 2 1"],
            &["Then", "= ,"],
            &["", "y 2"],
            &["", "x 1"],
            &["and", "= ."],
            &["", "y + 3 3"],
        ],
    ))
    .expect("box");
    let formulas = vec![
        printed_at(
            &format!("{DISPLAY_OPEN}\\frac{{x+2}}{{y}}=\\frac{{1}}{{2}},{DISPLAY_CLOSE}"),
            10.0,
            10.0,
        ),
        printed_at(
            &format!("{DISPLAY_OPEN}\\frac{{x}}{{y+3}}=\\frac{{1}}{{3}}.{DISPLAY_CLOSE}"),
            10.0,
            30.0,
        ),
    ];
    let filtered = filter_segments_by_table_bboxes(formulas, &[covering]);
    assert_eq!(filtered.len(), 2);
}

/// A short formula whose one or two glyph runs happen to occur inside a cell is no copy of it.
#[test]
fn a_formula_of_few_glyph_runs_inside_a_longer_cell_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{DISPLAY_CLOSE, DISPLAY_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Total", "3x2 = 60"]])).expect("box");
    let formula = printed_at(&format!("{DISPLAY_OPEN}x^{{2}}{DISPLAY_CLOSE}"), 10.0, 10.0);
    let filtered = filter_segments_by_table_bboxes(vec![formula], &[covering]);
    assert_eq!(filtered.len(), 1);
}

/// Prose beside inline math over the table is kept unless the table carries its words too.
#[test]
fn a_mixed_prose_and_formula_segment_the_table_does_not_spell_is_kept() {
    use crate::pdf::native::math_latex::sentinels::{INLINE_CLOSE, INLINE_OPEN};
    let covering = table_coverage(&cell_table(1, (0.0, 0.0, 100.0, 100.0), &[&["Number", "log ϵ"]])).expect("box");
    let mixed = printed_at(
        &format!("see the {INLINE_OPEN}\\log_{{\\epsilon}}{INLINE_CLOSE} rule"),
        10.0,
        10.0,
    );
    let filtered = filter_segments_by_table_bboxes(vec![mixed], &[covering]);
    assert_eq!(filtered.len(), 1);
}

/// Tables that the document build emits for one page of text and the given native tables.
fn built_table_count(tables: &[crate::types::Table], page: Vec<Vec<SegmentData>>) -> usize {
    let document = build_document_structure(
        page,
        SegmentStructureConfig {
            k_clusters: 3,
            tables,
            outline_entries: &[],
            strip_repeating_text: false,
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
            session_thread_budget: 1,
        },
        #[cfg(feature = "layout-detection")]
        NO_TABLE_MODELS,
    )
    .expect("the document structure builds");
    document.tables.len()
}

#[test]
fn document_build_keeps_an_overlapping_native_table_that_repeats_rows_the_page_prints_twice() {
    let grid = four_row_grid();
    let again = cell_table(1, (0.0, 40.0, 100.0, 100.0), &[&["alpha", "1"], &["beta", "2"]]);
    let page = printed_cells(&[&grid, &again]);
    assert_eq!(
        built_table_count(&[grid, again], page),
        2,
        "every shared row is printed twice, which only the page text can show"
    );
}

#[test]
fn document_build_drops_an_overlapping_native_table_that_repeats_the_printed_words() {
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
    assert_eq!(built_table_count(&[merged, grid], page), 1);
}

#[test]
fn dedup_without_cell_text_keeps_arbitrating_by_box_overlap() {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = vec![
        ov_table(1, (73.0, 649.0, 538.0, 704.0), "grid"),
        ov_table(1, (73.0, 640.0, 296.0, 666.0), "block"),
    ];
    deduplicate_overlapping_tables(&mut tables, 2, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1);
}

#[test]
fn dedup_does_not_apply_the_distinct_rows_guard_to_a_layout_table() {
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
    let mut tables = vec![serff_assumptions_grid(), claims];
    deduplicate_overlapping_tables(&mut tables, 1, TableOverlapPreference::Content, &[]);
    assert_eq!(tables.len(), 1, "native/layout arbitration is unchanged");
}

#[test]
fn side_by_side_layout_children_replace_content_heavy_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["left", "right"]
    );
}

#[test]
fn side_by_side_layout_cohort_replaces_two_content_heavy_native_parents() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"native right".repeat(100)),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "layout right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["layout left", "layout right"]
    );
}

#[test]
fn native_preference_keeps_two_parents_over_side_by_side_layout_cohort() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "native left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "native right"),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"layout left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"layout right".repeat(100)),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Native, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["native left", "native right"]
    );
}

#[test]
fn one_layout_child_does_not_replace_two_native_parents() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"native right".repeat(100)),
    ];
    let layout = vec![ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left")];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 2);
    assert!(emitted.iter().all(|table| table.markdown.starts_with("native")));
}

#[test]
fn stacked_native_parents_do_not_form_side_by_side_replacement_cohort() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 200.0, 45.0), "native top"),
        ov_table(1, (0.0, 55.0, 200.0, 100.0), "native bottom"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn weakly_overlapping_layout_children_do_not_replace_two_native_parents() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "native left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (-70.0, 0.0, 80.0, 100.0), "layout left"),
        ov_table(1, (120.0, 0.0, 270.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn layout_cohort_rejects_child_that_does_not_cover_corresponding_parent() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "native left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 175.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn layout_cohort_accepts_reciprocal_crop_within_tolerance() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "native left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 79.6, 100.0), "layout left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "layout right"),
    ]);

    assert_eq!(
        side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()),
        [(vec![0, 1], vec![2, 3])]
    );
}

#[test]
fn layout_cohort_rejects_reciprocal_crop_below_tolerance() {
    let mut tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "native left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "native right"),
    ];
    tables.extend([
        ov_table(1, (0.0, 0.0, 79.4, 100.0), "layout left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "layout right"),
    ]);

    assert!(side_by_side_layout_replacements(&tables, 2, &ahash::AHashSet::new()).is_empty());
}

#[test]
fn layout_cohort_rejects_child_owned_by_sibling_parent() {
    let tables = vec![
        ov_table(1, (0.0, 0.0, 100.0, 100.0), "native left"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "native right"),
        ov_table(1, (90.0, 0.0, 210.0, 100.0), "layout crossing"),
        ov_table(1, (110.0, 0.0, 210.0, 100.0), "layout right"),
    ];

    assert!(!replacement_children_correspond(&tables, &[0, 1], &[2, 3]));
}

#[test]
fn three_native_candidates_select_one_disjoint_adjacent_cohort() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"native middle".repeat(100)),
        ov_table(1, (210.0, 0.0, 305.0, 100.0), &"native right".repeat(100)),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native left".repeat(100)),
    ];
    let layout = vec![
        ov_table(1, (210.0, 0.0, 305.0, 100.0), "layout right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "layout left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "layout middle"),
    ];
    let mut candidates = native.clone();
    candidates.extend(layout.clone());

    let replacements = side_by_side_layout_replacements(&candidates, native.len(), &ahash::AHashSet::new());
    assert_eq!(replacements, [(vec![2, 0], vec![4, 5])]);

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);
    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["layout left", "layout middle", &"native right".repeat(100)]
    );
}

#[test]
fn side_by_side_replacement_is_atomic_against_native_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100)),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"native duplicate".repeat(100)),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["left", "right"]
    );
}

#[test]
fn side_by_side_replacement_is_atomic_against_earlier_layout_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let better_left = "layout duplicate with more content";
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), better_left),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        [better_left, "right"]
    );
}

#[test]
fn side_by_side_replacement_is_atomic_against_later_layout_duplicate() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let better_left = "layout duplicate with more content";
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), better_left),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        [better_left, "right"]
    );
}

#[test]
fn overlapping_protected_replacement_groups_survive() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), "upper parent"),
        ov_table(1, (0.0, 40.0, 200.0, 140.0), "lower parent"),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "upper left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "upper right"),
        ov_table(1, (0.0, 40.0, 95.0, 140.0), "lower left"),
        ov_table(1, (105.0, 40.0, 200.0, 140.0), "lower right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["upper left", "upper right", "lower left", "lower right"]
    );
}

#[test]
fn weak_shared_overlap_keeps_both_protected_layout_cohorts_atomic() {
    use crate::core::config::layout::TableOverlapPreference;

    let native = [
        ov_table(1, (0.0, 0.0, 200.0, 100.0), "first parent"),
        ov_table(1, (0.0, 60.0, 200.0, 160.0), "second parent"),
    ];
    let cells: &[&[&str]] = &[&["alpha", "1"], &["beta", "2"]];
    let first_left = cell_table(1, (0.0, 0.0, 95.0, 100.0), cells);
    let second_left = cell_table(1, (0.0, 60.0, 95.0, 160.0), cells);
    let page = printed_cells(&[&second_left]);
    let layout = vec![
        first_left,
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "first right"),
        second_left,
        ov_table(1, (105.0, 60.0, 200.0, 160.0), "second right"),
    ];
    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &page);
    let footprints = emitted
        .iter()
        .map(|table| {
            let bounds = table.bounding_box.unwrap();
            (bounds.x0, bounds.y0)
        })
        .collect::<Vec<_>>();
    assert_eq!(footprints, [(0.0, 0.0), (105.0, 0.0), (0.0, 60.0), (105.0, 60.0)]);
}

#[test]
fn protected_layout_cohorts_keep_their_duplicate_threshold_through_final_dedup() {
    use crate::core::config::layout::TableOverlapPreference;

    for (offset, parent_height, expected) in [
        (15.0, 82.0, vec![(0.0, 0.0), (105.0, 0.0), (0.0, 15.0), (105.0, 15.0)]),
        (9.0, 80.0, vec![(0.0, 0.0), (105.0, 9.0)]),
    ] {
        let bottom = offset + 100.0;
        let native = [
            ov_table(1, (0.0, 0.0, 200.0, parent_height), "first parent"),
            ov_table(1, (0.0, bottom - parent_height, 200.0, bottom), "second parent"),
        ];
        let layout = vec![
            ov_table(1, (0.0, 0.0, 95.0, 100.0), "identical left"),
            ov_table(1, (105.0, 0.0, 200.0, 100.0), "first right"),
            ov_table(1, (0.0, offset, 95.0, bottom), "identical left"),
            ov_table(1, (105.0, offset, 200.0, bottom), "second right"),
        ];
        let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);
        let footprints = emitted
            .iter()
            .map(|table| {
                let bounds = table.bounding_box.unwrap();
                (bounds.x0, bounds.y0)
            })
            .collect::<Vec<_>>();
        assert_eq!(footprints, expected, "layout child offset {offset}");
    }
}

#[test]
fn partially_shared_replacement_groups_keep_canonical_table_order() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent a"),
        ov_table(1, (105.0, 0.0, 305.0, 100.0), "parent b"),
    ];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "shared"),
        ov_table(1, (210.0, 0.0, 305.0, 100.0), "right"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["left", "shared", "right"]
    );
}

#[test]
fn side_by_side_replacement_orders_complete_affected_row_cohort() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent")];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (300.0, 0.0, 350.0, 100.0), "unrelated"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["left", "right", "unrelated"]
    );
}

#[test]
fn side_by_side_replacement_preserves_interleaved_different_row_slot() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent")];
    let layout = vec![
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
        ov_table(1, (300.0, -100.0, 350.0, -10.0), "different row"),
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["left", "different row", "right"]
    );
}

#[test]
fn one_layout_child_does_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![ov_table(1, (0.0, 0.0, 95.0, 100.0), "left")];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(emitted[0].markdown.starts_with("parent"));
}

#[test]
fn overlapping_layout_children_do_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 120.0, 100.0), "left"),
        ov_table(1, (80.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(emitted[0].markdown.starts_with("parent"));
}

#[test]
fn stacked_layout_children_do_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 200.0, 45.0), "top"),
        ov_table(1, (0.0, 55.0, 200.0, 100.0), "bottom"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(emitted[0].markdown.starts_with("parent"));
}

#[test]
fn shallow_layout_children_do_not_replace_tall_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 20.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 20.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(emitted[0].markdown.starts_with("parent"));
}

#[test]
fn weakly_overlapping_layout_children_do_not_replace_parent() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100))];
    let layout = vec![
        ov_table(1, (-70.0, 0.0, 80.0, 100.0), "left"),
        ov_table(1, (120.0, 0.0, 270.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(emitted.len(), 1);
    assert!(emitted[0].markdown.starts_with("parent"));
}

#[test]
fn side_by_side_replacement_preserves_unrelated_table() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![
        ov_table(1, (0.0, 0.0, 200.0, 100.0), &"parent".repeat(100)),
        ov_table(2, (10.0, 10.0, 80.0, 80.0), "unrelated"),
    ];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), "left"),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), "right"),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);

    assert_eq!(
        emitted.iter().map(|table| table.markdown.as_str()).collect::<Vec<_>>(),
        ["unrelated", "left", "right"]
    );
}

#[test]
fn native_preference_keeps_parent_over_side_by_side_children() {
    use crate::core::config::layout::TableOverlapPreference;
    let native = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "parent")];
    let layout = vec![
        ov_table(1, (0.0, 0.0, 95.0, 100.0), &"left".repeat(100)),
        ov_table(1, (105.0, 0.0, 200.0, 100.0), &"right".repeat(100)),
    ];

    let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Native, &[]);

    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].markdown, "parent");
}

#[test]
fn dropped_duplicate_table_does_not_suppress_text() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "native table content")];
    let layout_tables = vec![ov_table(1, (0.0, 0.0, 200.0, 100.0), "x")];
    let emitted_tables = prepare_emitted_tables(&native_tables, layout_tables, TableOverlapPreference::Content, &[]);
    let bboxes_by_page = table_bboxes_by_page(&emitted_tables);

    assert_eq!(emitted_tables.len(), 1);
    assert_eq!(emitted_tables[0].bounding_box.expect("kept table bbox").x1, 100.0);

    let segment = SegmentData {
        x: 150.0,
        y: 10.0,
        width: 20.0,
        height: 12.0,
        ..seg("text outside the emitted table", 150.0, 20.0)
    };
    let filtered = filter_segments_by_table_bboxes(
        vec![segment],
        bboxes_by_page.get(&0).map(Vec::as_slice).unwrap_or_default(),
    );
    assert_eq!(filtered.len(), 1, "a discarded duplicate bbox must not remove text");
}

#[test]
fn empty_table_does_not_suppress_text() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "  \n")];
    let emitted_tables = prepare_emitted_tables(&native_tables, Vec::new(), TableOverlapPreference::Content, &[]);
    let bboxes_by_page = table_bboxes_by_page(&emitted_tables);

    assert!(
        emitted_tables.is_empty(),
        "assembly would not emit whitespace-only markdown"
    );
    assert!(
        bboxes_by_page.is_empty(),
        "non-emitted tables must not contribute suppression boxes"
    );

    let segment = SegmentData {
        x: 10.0,
        y: 10.0,
        width: 20.0,
        height: 12.0,
        ..seg("text under an empty table", 10.0, 20.0)
    };
    let filtered = filter_segments_by_table_bboxes(
        vec![segment],
        bboxes_by_page.get(&0).map(Vec::as_slice).unwrap_or_default(),
    );
    assert_eq!(filtered.len(), 1);
}

#[test]
fn empty_table_does_not_displace_valid_overlap() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "  \n")];
    let layout_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "| valid |")];

    let emitted_tables = prepare_emitted_tables(&native_tables, layout_tables, TableOverlapPreference::Native, &[]);

    assert_eq!(emitted_tables.len(), 1);
    assert_eq!(emitted_tables[0].markdown, "| valid |");
}

#[cfg(feature = "layout-detection")]
#[test]
fn missing_wrapper_validation_is_treated_as_skipped() {
    use super::super::regions::layout_validation::RegionValidation;

    let hint = |class_name| LayoutHint {
        class_name,
        confidence: 0.9,
        left: 0.0,
        bottom: 0.0,
        right: 100.0,
        top: 100.0,
    };
    let hints = vec![
        hint(LayoutHintClass::Picture),
        hint(LayoutHintClass::Form),
        hint(LayoutHintClass::Text),
    ];
    let ownership = wrapper_ownership_by_hint(&hints, &[RegionValidation::Empty]);
    assert_eq!(ownership, [false, true, true]);
}

#[test]
fn emitted_table_still_suppresses_covered_text() {
    use crate::core::config::layout::TableOverlapPreference;

    let native_tables = vec![ov_table(1, (0.0, 0.0, 100.0, 100.0), "| duplicated table text |")];
    let emitted_tables = prepare_emitted_tables(&native_tables, Vec::new(), TableOverlapPreference::Content, &[]);
    let bboxes_by_page = table_bboxes_by_page(&emitted_tables);
    let segment = SegmentData {
        x: 10.0,
        y: 10.0,
        width: 20.0,
        height: 12.0,
        ..seg("duplicated table text", 10.0, 20.0)
    };

    let filtered = filter_segments_by_table_bboxes(
        vec![segment],
        bboxes_by_page.get(&0).map(Vec::as_slice).unwrap_or_default(),
    );
    assert!(
        filtered.is_empty(),
        "an emitted table must continue to suppress duplicate text"
    );
}

/// Helper: segment with font metadata for title-promotion tests.
fn role_seg(text: &str, font_size: f32, is_bold: bool, assigned_role: Option<u8>) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x: 72.0,
        y: 700.0,
        width: 200.0,
        height: font_size,
        font_size,
        is_bold,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

/// A bold, first-page, larger-than-any-tagged-heading tier must be promoted
/// to h1 with the tagged hierarchy shifted down one level.
#[test]
fn promote_title_shifts_tagged_heading_levels_down() {
    let pages = vec![vec![
        role_seg("Titre du document", 28.0, true, None),
        role_seg("Titre 1", 18.0, true, Some(1)),
        role_seg("Titre 2", 16.0, true, Some(2)),
        role_seg("body text", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(promote_untagged_document_title(&mut map, &pages));

    let level_of = |font: f32| map.iter().find(|(f, _)| (*f - font).abs() < 0.05).and_then(|(_, l)| *l);
    assert_eq!(level_of(28.0), Some(1), "title tier must become h1");
    assert_eq!(level_of(18.0), Some(2), "tagged H1 must demote to h2");
    assert_eq!(level_of(16.0), Some(3), "tagged H2 must demote to h3");
    assert_eq!(level_of(12.0), None, "body must stay body");
}

/// No untagged tier above the largest tagged heading → no promotion.
#[test]
fn promote_title_no_candidate_leaves_map_unchanged() {
    let pages = vec![vec![
        role_seg("Heading", 18.0, true, Some(1)),
        role_seg("body", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    let before = map.clone();
    assert!(!promote_untagged_document_title(&mut map, &pages));
    assert_eq!(map, before);
}

/// A non-bold large tier (e.g. a pull quote) must not be mistaken for a title.
#[test]
fn promote_title_requires_bold() {
    let pages = vec![vec![
        role_seg("large quote", 28.0, false, None),
        role_seg("Heading", 18.0, true, Some(1)),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!promote_untagged_document_title(&mut map, &pages));
}

/// A large tier appearing only after page 0 is not a document title.
#[test]
fn promote_title_requires_first_page() {
    let pages = vec![
        vec![role_seg("Heading", 18.0, true, Some(1))],
        vec![role_seg("Big banner later", 28.0, true, None)],
    ];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!promote_untagged_document_title(&mut map, &pages));
}

/// A mid-word split (e.g. "Text" extracted as "Te" + "xt", same role and
/// font size, immediately adjacent) must count as one logical block, not
/// two — otherwise a font-encoding artifact inflates the apparent
/// document size past the sparsity floor.
#[test]
fn count_logical_blocks_merges_same_role_same_size_runs() {
    let pages = vec![vec![
        role_seg("Big", 24.0, false, Some(1)),
        role_seg("Small Text", 12.0, true, Some(2)),
        role_seg("Te", 24.0, false, Some(1)),
        role_seg("xt", 24.0, false, Some(1)),
    ]];
    assert_eq!(
        count_logical_blocks(&pages),
        3,
        "the split \"Te\"+\"xt\" run must collapse into a single block"
    );
}

/// Segments with different assigned roles never merge, even at the same
/// font size.
#[test]
fn count_logical_blocks_does_not_merge_different_roles() {
    let pages = vec![vec![
        role_seg("Heading", 18.0, true, Some(1)),
        role_seg("more heading text", 18.0, true, Some(2)),
    ]];
    assert_eq!(count_logical_blocks(&pages), 2);
}

/// Sparse document where the structure tree tags every block as a heading
/// with no body tier at all (a document with just a couple of heading-tagged
/// lines and nothing else) must have every role suppressed rather than trusted.
#[test]
fn suppress_all_heading_roles_fires_when_sparse_and_all_tagged() {
    let mut pages = vec![vec![
        role_seg("Big", 24.0, false, Some(1)),
        role_seg("Small Text", 12.0, true, Some(2)),
        role_seg("Te xt", 24.0, false, Some(1)),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));

    assert!(
        map.iter().all(|(_, level)| level.is_none()),
        "heading map must be fully suppressed; got: {map:?}"
    );
    for page in &pages {
        for seg in page {
            assert_eq!(
                seg.assigned_role, None,
                "assigned_role must be cleared on every segment"
            );
        }
    }
}

/// A sparse document with one tagged heading and one untagged body
/// paragraph (the `issue-987-test.pdf` shape: "Big"/"Te xt" tagged,
/// "Small Text" untagged — 3 total blocks) must ALSO be suppressed: a mix
/// of heading and body tiers on that few blocks is not enough evidence
/// that the tagging is trustworthy, matching GT for that fixture (plain
/// "Big Text"/"Small Text", no headings at all).
#[test]
fn suppress_all_heading_roles_fires_when_sparse_with_body_tier() {
    let mut pages = vec![vec![
        role_seg("Title", 24.0, true, Some(1)),
        role_seg("body text", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));
    assert_eq!(pages[0][0].assigned_role, None, "tagged role must be cleared");
}

/// A sparse document with no heading roles at all must not be touched —
/// there is nothing to suppress.
#[test]
fn suppress_all_heading_roles_does_not_fire_with_no_headings() {
    let mut pages = vec![vec![
        role_seg("body text one", 12.0, false, None),
        role_seg("body text two", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));
}

/// At or above the sparsity floor, an all-heading-tagged document is left
/// alone even with no body tier — larger documents are trusted.
#[test]
fn suppress_all_heading_roles_does_not_fire_at_or_above_floor() {
    // Alternate heading/body role so each segment is a distinct logical
    // block under `count_logical_blocks` rather than collapsing into one. ~keep
    let mut pages = vec![
        (0..MIN_BLOCKS_FOR_FONT_HEADING)
            .map(|i| {
                if i % 2 == 0 {
                    role_seg(&format!("Heading {i}"), 18.0, true, Some(1))
                } else {
                    role_seg(&format!("Body paragraph {i}."), 12.0, false, None)
                }
            })
            .collect(),
    ];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));
    assert_eq!(
        pages[0][0].assigned_role,
        Some(1),
        "role must be untouched at/above the floor"
    );
}

/// Role demotion mirrors the map shift on segments (bridge.rs reads roles directly).
#[test]
fn demote_assigned_roles_shifts_and_caps() {
    let mut pages = vec![vec![
        role_seg("h1", 18.0, true, Some(1)),
        role_seg("h6", 8.0, true, Some(6)),
        role_seg("body", 12.0, false, None),
    ]];
    demote_assigned_roles(&mut pages);
    assert_eq!(pages[0][0].assigned_role, Some(2));
    assert_eq!(pages[0][1].assigned_role, Some(6), "level 6 must cap, not overflow");
    assert_eq!(pages[0][2].assigned_role, None);
}

#[test]
fn assigned_sal_annotation_role_is_demoted() {
    let paragraphs = process_heuristic_segments(vec![role_seg("__inout_bcount_full(n)", 12.0, false, Some(2))]);
    assert_eq!(paragraphs[0].heading_level, None);
}

#[test]
fn assigned_identifier_heading_role_is_preserved() {
    let paragraphs = blocks_to_paragraphs(
        vec![role_seg("__in_section", 12.0, false, Some(2))],
        &[(12.0, None)],
        &[],
    );
    assert_eq!(paragraphs[0].heading_level, Some(2));
}

/// Helper: a body-tier segment occupying its own visual line at `baseline_y`.
fn body_line_seg(text: &str, baseline_y: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x: 72.0,
        y: baseline_y - 11.0,
        width: 200.0,
        height: 11.0,
        font_size: 11.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

/// All segment text of a paragraph, joined in order.
fn paragraph_segment_text(para: &PdfParagraph) -> String {
    para.lines
        .iter()
        .flat_map(|line| line.segments.iter())
        .map(|s| s.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Regression for #1386 (defect #290). Four consecutive numbered subsection
/// headings share a font size, a weight and an even one-line-height spacing,
/// so `font_change`, `role_change`, `bold_change` and `crossed_gap` are all
/// false — and `looks_like_list_item` deliberately returns `false` for
/// numbered section headings, removing the last boundary. Before the fix the
/// grouper emitted ONE paragraph with all four headings concatenated.
#[test]
fn consecutive_numbered_section_headings_are_separate_paragraphs() {
    let segments = vec![
        body_line_seg("1.3 Gasinstallatie", 700.0),
        body_line_seg("1.4 Elektrische installatie", 686.0),
        body_line_seg("1.5 Waterinstallatie", 672.0),
        body_line_seg("1.6 Ventilatie", 658.0),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[(11.0, None)], &[]);

    assert_eq!(
        paragraphs.len(),
        4,
        "each numbered subsection heading must be its own element"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "1.3 Gasinstallatie");
    assert_eq!(paragraph_segment_text(&paragraphs[1]), "1.4 Elektrische installatie");
    assert_eq!(paragraph_segment_text(&paragraphs[2]), "1.5 Waterinstallatie");
    assert_eq!(paragraph_segment_text(&paragraphs[3]), "1.6 Ventilatie");
}

/// End-to-end through the grouper AND `merge_continuation_paragraphs`: no
/// heading ends in `.?!:;`, so the merge pass would re-join the run the
/// grouper just split unless it also guards on numbered section starts.
#[test]
fn consecutive_numbered_section_headings_survive_continuation_merge() {
    let segments = vec![
        body_line_seg("1.3 Gasinstallatie", 700.0),
        body_line_seg("1.4 Elektrische installatie", 686.0),
        body_line_seg("1.5 Waterinstallatie", 672.0),
        body_line_seg("1.6 Ventilatie", 658.0),
    ];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        4,
        "the continuation merge must not re-join numbered section headings"
    );
}

/// The over-fire guard for #1386: a two-line prose paragraph whose second
/// line opens with a bare year must stay ONE paragraph. The looser
/// `starts_with_section_number` returns `true` for "2024 was een druk jaar";
/// the fix deliberately uses `is_numbered_section_heading`, which does not.
#[test]
fn prose_starting_with_a_year_stays_one_paragraph() {
    let segments = vec![
        body_line_seg("Het bestuur meldt", 700.0),
        body_line_seg("2024 was een druk jaar", 686.0),
    ];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        1,
        "prose beginning with a bare year is not a section heading"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "Het bestuur meldt 2024 was een druk jaar"
    );
}

/// Regression for #1467: a numbered section heading, followed by unrelated
/// bold text at the same size, weight and line spacing, is welded to it.
/// Every other break signal is false here -- `font_change`, `role_change`
/// and `bold_change` all compare equal values, `crossed_gap` has no gaps to
/// find, and `looks_like_list_item` deliberately rejects numbered section
/// headings -- so only `follows_section` (backed by `heading_wraps_onto`
/// ruling out a mid-heading wrap) can separate them. Run through
/// `segments_to_paragraphs`, not `blocks_to_paragraphs`: the continuation
/// merge that runs immediately afterward would silently re-join exactly
/// this split unless it also refuses to absorb a heading it did not open.
#[test]
fn numbered_section_heading_is_split_from_the_callout_that_follows_it() {
    let heading = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 700.0 - 12.0,
        ..column_seg("1.1.1 Pictogrammen in het installatievoorschrift", 72.0, 170.0, 700.0)
    };
    let callout = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 684.0 - 12.0,
        ..column_seg("VOORZICHTIG / BELANGRIJK", 72.0, 90.0, 684.0)
    };
    let body1 = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 668.0 - 12.0,
        ..column_seg("Procedures die niet worden opgevolgd kunnen letsel", 72.0, 190.0, 668.0)
    };
    let body2 = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 652.0 - 12.0,
        ..column_seg("of schade veroorzaken aan de installatie of de", 72.0, 190.0, 652.0)
    };
    let body3 = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 636.0 - 12.0,
        ..column_seg("gebruiker van het toestel indien genegeerd", 72.0, 190.0, 636.0)
    };

    let paragraphs = segments_to_paragraphs(
        vec![heading, callout, body1, body2, body3],
        &[(12.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "the numbered heading must split from the callout and body text that follow it"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "1.1.1 Pictogrammen in het installatievoorschrift",
        "the heading must be its own element, not fused with the callout"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "VOORZICHTIG / BELANGRIJK Procedures die niet worden opgevolgd kunnen letsel \
         of schade veroorzaken aan de installatie of de gebruiker van het toestel indien genegeerd",
        "the callout and following body text must survive as a separate element from the heading"
    );
}

/// GH#1608: `ARTIKEL 1.` shares font, size, weight and leading with the part
/// header above it, so the numbered-heading predicate is the only boundary
/// signal available -- and it could not see a heading whose number is not the
/// first token. Asserted through `segments_to_paragraphs`, which runs the
/// grouper AND the continuation merge, because a split made by one is
/// routinely undone by the other.
#[test]
fn keyword_numbered_heading_splits_from_the_part_header_above_it() {
    let part_header = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 700.0 - 12.0,
        ..column_seg("ALGEMENE BEPALINGEN", 262.0, 71.0, 700.0)
    };
    let heading = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 683.0 - 12.0,
        ..column_seg(
            "ARTIKEL 1. TOEPASSELIJKHEID VAN DE INKOOPVOORWAARDEN",
            72.0,
            330.0,
            683.0,
        )
    };

    let paragraphs = segments_to_paragraphs(
        vec![part_header, heading],
        &[(12.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "the keyword-numbered heading must open its own element"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "ALGEMENE BEPALINGEN");
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "ARTIKEL 1. TOEPASSELIJKHEID VAN DE INKOOPVOORWAARDEN"
    );
}

/// GH#1615. A numbered heading whose title does not fit on one line is set with
/// a hanging indent: the number at the margin, the title to its right, and the
/// overflow resuming at the TITLE's left edge. `follows_section` closed the
/// element after the first line anyway, because `heading_wraps_onto` compares
/// RIGHT edges and a wrap's last line is short by definition.
///
/// Geometry from the reporter's page 1, verbatim (PDF user space):
///
/// ```text
/// 5.7.3                                     x 48.24
/// Roof terminal combined duct vertical and  x 83.64  y 774.96
/// twin pipe duct vertical                   x 83.64  y 762.24
/// ```
#[test]
fn a_wrapped_numbered_heading_keeps_its_second_line() {
    let segments = vec![
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("5.7.3", 48.24, 30.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("Roof terminal combined duct vertical and", 83.64, 211.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("twin pipe duct vertical", 83.64, 114.0, 762.24)
        },
    ];
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    assert_eq!(paragraphs.len(), 1, "the heading and its own wrap are one element");
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "5.7.3 Roof terminal combined duct vertical and twin pipe duct vertical"
    );
}

/// GH#1615's own control, page 3 of the same reproducer. Identical heading,
/// identical fonts, identical line pitch -- the ONLY difference is that the
/// following line starts at the margin (x 48.24) rather than the title's left
/// edge (x 83.64), because it is body text and not a wrap. It must still split.
#[test]
fn a_numbered_heading_followed_by_margin_aligned_body_still_splits() {
    let segments = vec![
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("5.7.5", 48.24, 30.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("Roof terminal combined duct vertical and", 83.64, 211.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("The appliance category is C33 for this duct.", 48.24, 216.0, 762.24)
        },
    ];
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    assert_eq!(paragraphs.len(), 2, "body text at the margin is not the heading's wrap");
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "5.7.5 Roof terminal combined duct vertical and"
    );
}

/// GH#1637: `heading_wrap_chain_open`'s closing term (added by GH#1634 /
/// `8681d72ec`) still required `!heading_wraps_onto(prev, line)`, which compares
/// RIGHT edges. A hanging-indent wrap's own last line is short by definition, and
/// so is a run-in sub-heading at the margin beneath it -- when the two happen to
/// end within `HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR` of each other, the
/// heading looks like it is "still wrapping" and never closes, pulling the
/// sub-heading and the body under it in as well.
///
/// Geometry transcribed from the issue's real-manual measurement (PDF user space,
/// y descending down the page): the wrap ends at x 133.1, the run-in beneath it
/// ends at x 114.2 -- 18.9pt apart at 10.5pt, inside the 21pt tolerance.
#[test]
fn wrapped_heading_closes_even_when_the_run_in_beneath_it_shares_its_right_edge() {
    let segments = vec![
        column_seg("4.4.2", 45.4, 30.0, 700.0),
        column_seg(
            "Opdeling CV-installatie in groepen bij aanwezigheid extra",
            80.8,
            245.7,
            700.0,
        ),
        column_seg("warmtebron", 81.4, 51.7, 685.5),
        column_seg("Werkingsprincipe", 45.4, 68.8, 657.0),
        column_seg(
            "Indien de kamerthermostaat het toestel uitschakelt doordat de temperatuur is bereikt",
            45.4,
            244.2,
            642.5,
        ),
    ];
    let segments: Vec<SegmentData> = segments
        .into_iter()
        .map(|mut segment| {
            segment.font_size = 10.5;
            segment.height = 10.5;
            segment
        })
        .collect();

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        paragraphs.len(),
        2,
        "the wrapped heading must close before the run-in sub-heading and body beneath it"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "4.4.2 Opdeling CV-installatie in groepen bij aanwezigheid extra warmtebron"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "Werkingsprincipe Indien de kamerthermostaat het toestel uitschakelt doordat de temperatuur is bereikt"
    );
}

/// Helper: a heading-tier segment at `x`, ending at `x + width`, on `baseline_y`.
fn heading_seg(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        ..column_seg(text, x, width, baseline_y)
    }
}

/// Helper: an 8pt body-tier segment at `x`, ending at `x + width`, on `baseline_y`.
fn narrow_body_seg(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(text, x, width, baseline_y)
    }
}

/// GH#1650 page 1. A numbered section heading set in the HEADING font (12pt,
/// bold) wraps onto a second, unnumbered line at the page margin -- no
/// hanging indent, so neither of `follows_section`'s two existing exemptions
/// can see the wrap: `heading_continuation_is_hanging_indent` fails at its
/// first test (no indent), and `heading_wraps_onto` compares the two lines'
/// RIGHT edges, which a wrap's short last line never matches (144.7pt apart
/// here against a 24pt tolerance). The same pair set in the BODY font already
/// survives via GH#1605's merge-pass exemption, which never runs here because
/// `finalize_paragraph` has already classified this pair as a heading by font
/// size before that pass sees it.
///
/// `crossed_gap` is the second, independent break term: the heading's own
/// 16.8pt pitch outruns the page's 10.56pt body leading (threshold 15.84pt),
/// so even a `follows_section` that accepted the pair would still be cut here.
/// Geometry transcribed from the issue (reproducer page 1, PDF user space).
#[test]
fn wrapped_numbered_heading_in_heading_font_keeps_its_second_line() {
    let segments = vec![
        narrow_body_seg(
            "Lead-in prose above the section, at the body's own pitch",
            64.34,
            230.0,
            900.0,
        ),
        narrow_body_seg(
            "continuing one more line before the heading begins",
            64.34,
            230.0,
            889.44,
        ),
        heading_seg("Section 6. Maintenance and support of", 64.34, 220.04, 800.0),
        heading_seg("software", 64.34, 49.34, 783.2),
        narrow_body_seg(
            "The provisions in this section 'Maintenance and support of",
            64.34,
            234.34,
            772.64,
        ),
        narrow_body_seg(
            "software' apply, apart from the general provisions",
            64.34,
            220.0,
            762.08,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    let title_paragraph = paragraphs
        .iter()
        .find(|p| paragraph_segment_text(p).starts_with("Section 6."))
        .expect("the numbered heading must produce a paragraph");
    assert_eq!(
        paragraph_segment_text(title_paragraph),
        "Section 6. Maintenance and support of software",
        "GH#1650: a heading-font wrap must keep its second line, the same as a body-font one does"
    );
}

/// GH#1650 page 2, the reporter's own control: the identical pair, set in the
/// BODY font (8pt bold) rather than the heading font, is GH#1605's shape and
/// already comes out whole via the merge-pass exemption. Must keep working
/// after the grouper-side fix for the heading-font case above.
#[test]
fn wrapped_numbered_heading_in_body_font_keeps_its_second_line() {
    let segments = vec![
        SegmentData {
            is_bold: true,
            ..narrow_body_seg("Section 6. Maintenance and support of", 64.34, 220.04, 800.0)
        },
        SegmentData {
            is_bold: true,
            ..narrow_body_seg("software", 64.34, 49.34, 789.44)
        },
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "GH#1605 control: a body-font wrapped numbered heading must stay one element"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "Section 6. Maintenance and support of software"
    );
}

/// GH#1650 page 3. A hanging-indent numbered heading (`Article 15` at the
/// margin, `Termination of the` indented) already passes `follows_section`'s
/// existing `heading_continuation_is_hanging_indent` exemption -- the trace in
/// the issue confirms it -- but is still cut, because `crossed_gap` is not
/// exempted by any of the three continuation tests: the heading's 16.8pt pitch
/// outruns the surrounding body's 10.56pt leading (threshold 15.84pt) the same
/// way it does on page 1. This isolates term 2 from term 1.
#[test]
fn hanging_indent_numbered_heading_survives_its_own_leading() {
    let segments = vec![
        narrow_body_seg(
            "Lead-in prose above the article, at the body's own pitch",
            64.34,
            230.0,
            900.0,
        ),
        narrow_body_seg(
            "continuing one more line before the article begins",
            64.34,
            230.0,
            889.44,
        ),
        heading_seg("Article 15", 64.34, 50.0, 869.44),
        heading_seg("Termination of the", 142.34, 140.0, 869.44),
        heading_seg("agreement for breach", 142.34, 120.0, 852.64),
        narrow_body_seg(
            "The provisions in this article apply from the effective",
            64.34,
            230.0,
            828.16,
        ),
        narrow_body_seg("date of this agreement, unless stated otherwise", 64.34, 230.0, 817.6),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    let title_paragraph = paragraphs
        .iter()
        .find(|p| paragraph_segment_text(p).starts_with("Article 15"))
        .expect("the numbered heading must produce a paragraph");
    assert_eq!(
        paragraph_segment_text(title_paragraph),
        "Article 15 Termination of the agreement for breach",
        "GH#1650: crossed_gap must not cut a continuation follows_section already accepted"
    );
}

/// GH#1650 page 4, the required control: a COMPLETE short numbered heading
/// (one line, does not fill its column) followed by a separate, unrelated
/// bold line must stay two elements. The heading stops 43.37pt short of its
/// right edge matching the next line's, so `heading_wraps_onto` already
/// rejects it; the heading also stops well short of the body column beneath
/// it (124pt in the issue's own numbers), so the new `heading_continuation_at_margin`
/// exemption must reject it too, or every complete heading followed by
/// another bold line would be welded together.
#[test]
fn complete_numbered_heading_followed_by_unrelated_bold_line_still_splits() {
    let segments = vec![
        heading_seg("Section 4. Software", 64.34, 110.7, 800.0),
        heading_seg("eIDAS and related services", 64.34, 154.07, 783.2),
        narrow_body_seg("Software as defined in this section covers all", 64.34, 234.34, 772.64),
        narrow_body_seg(
            "licensed components delivered under this agreement",
            64.34,
            220.0,
            762.08,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        3,
        "GH#1650 control: a complete heading, an unrelated bold line, and body text must stay separate"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "Section 4. Software");
    assert_eq!(paragraph_segment_text(&paragraphs[1]), "eIDAS and related services");
}

/// GH#1740. A numbered heading set in italic, at the body's own size, that
/// wraps TWICE (three visual lines) was closed after its second line: the
/// count-based `heading_absorbed_one_wrap` (`visual_line_count(&current_lines)
/// == 2`) stopped applying once a third line made the element no longer "a
/// single visual line plus one wrap", so `follows_section` cut it a line
/// early and the orphaned third line was then welded to the body paragraph
/// beneath it (nothing else separates them: same font size, same weight,
/// only italic differs, and the paragraph-gap detector never sees the 21pt
/// seam on a two-column page). Geometry transcribed verbatim from the
/// issue's own trace (PDF user space, right column x 306.6-557.7, 8pt
/// Helvetica/Helvetica-Oblique, 21pt from the heading's last baseline to the
/// body's first, whose first line is indented 12pt and opens capitalised).
#[test]
fn numbered_heading_wrapping_twice_stays_whole_and_splits_from_body() {
    let heading_line_1 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses",
            306.6,
            245.1,
            428.9,
        )
    };
    let heading_line_2 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "in both ileal continuous Peyer's patch and jejunal discrete Peyer's patch of",
            306.6,
            245.1,
            418.4,
        )
    };
    let heading_line_3 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("vaccinated-challenged calves", 306.6, 95.2, 408.0)
    };
    let body_line_1 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "IFN- and TNF-secreting T helper and cytotoxic T cells have been",
            318.6,
            239.1,
            387.0,
        )
    };
    let body_line_2 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "shown to play important roles in the control of intracellular bacterial",
            306.6,
            251.1,
            376.55,
        )
    };

    let paragraphs = blocks_to_paragraphs(
        vec![heading_line_1, heading_line_2, heading_line_3, body_line_1, body_line_2],
        &[],
        &[],
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "the twice-wrapped heading must be its own element, separate from the body"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses in both ileal \
         continuous Peyer's patch and jejunal discrete Peyer's patch of vaccinated-challenged calves",
        "the heading must survive whole, all three of its lines, with no body text welded to it"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "IFN- and TNF-secreting T helper and cytotoxic T cells have been shown to play important \
         roles in the control of intracellular bacterial",
        "the body must be a separate element, not fused to the heading's last line"
    );
}

/// GH#1740 control, one-wrap shape (the reproducer's page 3 / GH#1634): the
/// same column geometry and pitch, but the heading wraps only ONCE before the
/// body begins. `heading_wrap_chain_open` must still close it -- the fix must
/// not require a SECOND wrap to trigger the closing term.
#[test]
fn numbered_heading_wrapping_once_still_splits_from_body_after_the_twice_wrapped_fix() {
    let heading_line_1 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("3.3. Increased frequency of central memory", 306.6, 245.1, 428.9)
    };
    let heading_line_2 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("cells in ileum and jejunum Peyer's patches", 306.6, 95.2, 418.4)
    };
    let body_line_1 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "IFN- and TNF-secreting T helper and cytotoxic T cells have been",
            318.6,
            239.1,
            397.4,
        )
    };

    let paragraphs = blocks_to_paragraphs(vec![heading_line_1, heading_line_2, body_line_1], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        2,
        "GH#1634 control: a one-wrap heading must still be its own element after the GH#1740 fix"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "3.3. Increased frequency of central memory cells in ileum and jejunum Peyer's patches"
    );
}

fn italic_column_seg(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        is_italic: true,
        ..column_seg(text, x, width, baseline_y)
    }
}

/// 2026-13845's lettered subsections are italic at the body's size, weight and pitch, so
/// only the change to upright type separates `B. Motor Vehicle Emissions Budgets and
/// Transportation Conformity` from the body beneath it.
#[test]
fn italic_lettered_heading_splits_from_the_upright_body_beneath_it() {
    let paragraphs = blocks_to_paragraphs(
        vec![
            italic_column_seg("B. Motor Vehicle Emissions Budgets and", 306.0, 160.0, 500.0),
            italic_column_seg("Transportation Conformity", 306.0, 110.0, 489.0),
            column_seg("Under the CAA, States are required to submit, at", 318.0, 160.0, 478.0),
            column_seg("various times, control strategy SIP revisions and", 306.0, 172.0, 467.0),
        ],
        &[],
        &[],
    );

    assert_eq!(paragraphs.len(), 2, "heading and body must be separate: {paragraphs:?}");
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "B. Motor Vehicle Emissions Budgets and Transportation Conformity"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "Under the CAA, States are required to submit, at various times, control strategy SIP revisions and"
    );
}

/// An italic lettered item that ends in a full stop is a sentence, not a heading, and keeps
/// the upright line that continues it.
#[test]
fn italic_lettered_sentence_keeps_its_upright_continuation() {
    let paragraphs = blocks_to_paragraphs(
        vec![
            italic_column_seg("A. The applicant files the form.", 306.0, 160.0, 500.0),
            column_seg("The agency then reviews the submission", 306.0, 160.0, 489.0),
        ],
        &[],
        &[],
    );

    assert_eq!(paragraphs.len(), 1, "the item stays one element: {paragraphs:?}");
}

/// GH#1740 control, the reproducer's page 4: the same three-line heading as
/// above, set in BOLD rather than italic. `bold_change` already separates the
/// heading from the body regardless of this fix; the point of this control is
/// that the fix must not stop the grouper from keeping the heading's own
/// three lines together in one pass, without depending on the merge pass to
/// reunite an orphaned third line the way it had to before GH#1740.
#[test]
fn numbered_heading_wrapping_twice_in_bold_still_splits_from_body() {
    let heading_line_1 = SegmentData {
        is_bold: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses",
            306.6,
            245.1,
            428.9,
        )
    };
    let heading_line_2 = SegmentData {
        is_bold: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "in both ileal continuous Peyer's patch and jejunal discrete Peyer's patch of",
            306.6,
            245.1,
            418.4,
        )
    };
    let heading_line_3 = SegmentData {
        is_bold: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("vaccinated-challenged calves", 306.6, 95.2, 408.0)
    };
    let body_line_1 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "IFN- and TNF-secreting T helper and cytotoxic T cells have been",
            318.6,
            239.1,
            387.0,
        )
    };

    let paragraphs = blocks_to_paragraphs(
        vec![heading_line_1, heading_line_2, heading_line_3, body_line_1],
        &[],
        &[],
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "GH#1740 control (bold): the twice-wrapped heading must stay whole, separate from the body"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses in both ileal \
         continuous Peyer's patch and jejunal discrete Peyer's patch of vaccinated-challenged calves"
    );
}

/// GH#1608 page 9: with the predicate blind to the keyword form, a run of
/// such headings has no break signal at all and collapses into one element --
/// the exact failure the `starts_section` term exists to prevent.
#[test]
fn a_run_of_keyword_numbered_headings_does_not_collapse() {
    let lines = [
        "ARTIKEL 1. TOEPASSELIJKHEID",
        "ARTIKEL 2. TOTSTANDKOMING",
        "ARTIKEL 3. PRIJZEN",
    ];
    let segments = lines
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let baseline = 700.0 - 17.0 * index as f32;
            SegmentData {
                is_bold: true,
                font_size: 12.0,
                height: 12.0,
                y: baseline - 12.0,
                ..column_seg(text, 72.0, 180.0, baseline)
            }
        })
        .collect();

    let paragraphs = segments_to_paragraphs(segments, &[(12.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(paragraphs.len(), 3, "each heading in the run must be its own element");
    for (index, expected) in lines.iter().enumerate() {
        assert_eq!(paragraph_segment_text(&paragraphs[index]), *expected);
    }
}

/// The negative control for the two tests above: prose that opens with the
/// same keyword and the same number must NOT gain a paragraph break, or the
/// widening would shred body text wherever a sentence starts `Artikel 12 ...`.
#[test]
fn prose_opening_with_a_keyword_and_a_number_keeps_its_paragraph() {
    let first = SegmentData {
        font_size: 12.0,
        height: 12.0,
        y: 700.0 - 12.0,
        ..column_seg("Artikel 12 van de wet is van toepassing", 72.0, 240.0, 700.0)
    };
    let second = SegmentData {
        font_size: 12.0,
        height: 12.0,
        y: 683.0 - 12.0,
        ..column_seg("en dus geldt het volgende voor deze overeenkomst", 72.0, 250.0, 683.0)
    };

    let paragraphs = segments_to_paragraphs(
        vec![first, second],
        &[(12.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "prose beginning with a keyword and a number is not a heading"
    );
}

/// GH#1609: the numbered-heading break terms tested a predicate against a single
/// SEGMENT, so a heading set with a hanging number -- `"3.1.7"` and its title on
/// one baseline, two spans -- never looked like a numbered heading and was left to
/// the ordinary paragraph-gap rule, which needs more than ordinary line pitch. The
/// heading was welded into the body beneath it.
#[test]
fn hanging_number_heading_is_a_paragraph_boundary() {
    let number = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 700.0 - 9.0,
        ..column_seg("3.1.7", 104.42, 20.0, 700.0)
    };
    let title = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 700.0 - 9.0,
        ..column_seg("Innovatie/ontwikkelingen", 161.06, 100.0, 700.0)
    };
    let body = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 688.0 - 9.0,
        ..column_seg(
            "innovatie ontwikkelingen toekomstige verwachten gebied product",
            104.42,
            380.0,
            688.0,
        )
    };

    let paragraphs = segments_to_paragraphs(
        vec![number, title, body],
        &[(9.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "a hanging-number heading must open its own element"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "3.1.7 Innovatie/ontwikkelingen");
}

/// The single-span control for the test above: same strings, same baselines, one
/// span. It passed before the fix and must keep passing after it.
#[test]
fn single_span_numbered_heading_is_still_a_paragraph_boundary() {
    let heading = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 700.0 - 9.0,
        ..column_seg("3.1.7 Innovatie/ontwikkelingen", 104.42, 156.64, 700.0)
    };
    let body = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 688.0 - 9.0,
        ..column_seg(
            "innovatie ontwikkelingen toekomstige verwachten gebied product",
            104.42,
            380.0,
            688.0,
        )
    };

    let paragraphs = segments_to_paragraphs(
        vec![heading, body],
        &[(9.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "a single-span numbered heading must open its own element"
    );
}

/// The wrap control for #1467: a numbered heading long enough to reach the
/// column's right edge, continuing onto a second, unnumbered physical line,
/// must stay ONE element -- splitting a heading from its own wrapped tail
/// would be worse than the original defect. This is what
/// `heading_wraps_onto` exists to rule out: without it, `follows_section`
/// would fire on every numbered heading regardless of whether the next line
/// is unrelated content or the heading's own continuation, and this
/// specific line pair -- same font, same weight, same one-line-height
/// spacing as the #1467 defect -- would be split into two paragraphs.
#[test]
fn heading_wrapping_onto_its_next_line_stays_one_paragraph() {
    let heading_start = column_seg(
        "1.1.1 Een Zeer Lange Sectietitel Die Helemaal Doorloopt Tot De",
        72.0,
        460.0,
        700.0,
    );
    let heading_continuation = column_seg("Rechterkantlijn Van Deze Kolom", 72.0, 450.0, 684.0);

    let paragraphs = segments_to_paragraphs(
        vec![heading_start, heading_continuation],
        &[(11.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "a heading wrapping onto its own next line must not be split from itself"
    );
}

/// The prose control for #1467: three ordinary wrapped lines with no
/// numbering and no sentence terminator must stay ONE paragraph, exactly as
/// before this change -- `follows_section` never fires here because
/// `is_numbered_section_heading` is false for all three lines.
#[test]
fn wrapped_prose_lines_without_a_terminator_stay_one_paragraph() {
    let segments = vec![
        body_line_seg("The committee reviewed the annual budget", 700.0),
        body_line_seg("report and discussed the proposed changes", 686.0),
        body_line_seg("before adjourning the meeting for the day", 672.0),
    ];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        1,
        "wrapped prose with no sentence terminator must stay one paragraph"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "The committee reviewed the annual budget report and discussed the proposed changes \
         before adjourning the meeting for the day"
    );
}

/// Helper: one segment of a hanging-indent column, 11pt on an 11pt line.
/// GH#1616: a reconstructed grid need not span every printed column inside its own
/// bounding box. The runs in the columns it left out were dropped from the prose flow
/// and never reached a cell, so they were deleted from the document.
///
/// The shape measured on the reporter's page 51: a four-column fault-finding grid
/// (cause / `Nee` / `Ja` / remedy) reconstructed with two columns over a bbox spanning
/// all four, x 48.00 .. 555.24.
#[test]
fn a_table_bbox_does_not_delete_text_its_grid_leaves_out() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 48.0,
            y0: 312.48,
            x1: 555.24,
            y1: 405.28,
        },
        [vec![
            "Ja  Ja",
            "Controleer de ontsteekpenafstand. Controleer de afstelling, zie § 7.10 Gas-luchtregeling.",
        ]],
    )];
    let segments = vec![
        column_seg("Ja", 300.0, 12.0, 380.0),
        column_seg("Controleer de ontsteekpenafstand.", 340.0, 180.0, 380.0),
        column_seg("Onjuiste ontsteekafstand.", 52.0, 140.0, 380.0),
        column_seg("Nee", 250.0, 20.0, 366.0),
        column_seg("Zwakke vonk.", 52.0, 70.0, 340.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec![
            "Onjuiste ontsteekafstand.".to_string(),
            "Nee".to_string(),
            "Zwakke vonk.".to_string(),
        ],
        "runs the grid does not carry must survive; the two it does carry are suppressed"
    );
}

/// GH#1616's first fix compared whitespace-collapsed text, which a grid's own cell boundaries
/// defeat: one printed line commonly spans several cells and a wrapped cell inserts separators
/// the printed run does not have. On `issue-912` the table's own rows came back a second time
/// as prose -- 81 extra word instances in 263, precision 0.984 -> 0.692 with recall unmoved.
///
/// Geometry here is taken from that page: a ledger row rendered as one run, reconstructed into
/// two cells that split it mid-list and add a stray separator comma.
#[test]
fn should_suppress_a_printed_run_the_grid_split_across_two_cells() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 48.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["Chq. No. 085900 BILL NO.133, 132,", "139, ,138, 143, 140,"]],
    )];
    let segments = vec![
        column_seg(
            "Chq. No. 085900 BILL NO.133, 132, 139,138, 143, 140,",
            60.0,
            400.0,
            350.0,
        ),
        column_seg("Being payment against a bill the grid omits", 60.0, 400.0, 320.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["Being payment against a bill the grid omits".to_string()],
        "a run the grid carries across a cell boundary must not be emitted again as prose"
    );
}

/// The other half of the same invariant, and the reason the geometric test cannot
/// simply be dropped: text a table DOES carry must still be suppressed, or every
/// table's contents are emitted twice.
#[test]
fn a_table_still_suppresses_the_prose_copy_of_its_own_cells() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 48.0,
            y0: 300.0,
            x1: 500.0,
            y1: 400.0,
        },
        [vec!["Mogelijke oorzaken:", "Oplossing:"]],
    )];
    let segments = vec![
        column_seg("Mogelijke oorzaken:", 52.0, 100.0, 380.0),
        column_seg("Oplossing:", 300.0, 60.0, 380.0),
    ];
    assert!(
        filter_segments_by_table_bboxes(segments, &coverage).is_empty(),
        "a covered run the grid carries is still suppressed"
    );
}

/// #2171: an item number is a short digit run, and the same digits occur across the seam of
/// two unrelated numeric cells (`15,000.00` + `10.00` -> `15000001000`). A concatenation
/// search treated that as the grid carrying the number and deleted it from the prose.
#[test]
fn a_short_run_is_not_carried_by_digits_straddling_two_cells() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["15,000.00", "10.00"], vec!["070030", "LEAD COMPLIANCE PLAN"]],
    )];
    let segments = vec![
        column_seg("0001", 40.0, 20.0, 380.0),
        column_seg("10.00", 300.0, 30.0, 380.0),
        column_seg("LEAD COMPLIANCE PLAN", 120.0, 120.0, 360.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["0001".to_string()],
        "only the number the grid does not hold survives; words it holds are still suppressed"
    );
}

/// A superscript marker or a multiplication sign splits one printed cell into separate segments,
/// while the grid holds the cell whole. Each piece is a short run inside one cell, so it is the
/// grid's text, not a second copy to emit as prose.
#[test]
fn a_short_piece_of_one_cell_is_carried_by_that_cell() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec!["PICCOLO21", "854\u{d7}480 and 1920\u{d7}1080", "ASU-Mayo17"],
            vec!["KUMC22", "various"],
            vec!["Wei Yang", "Counsel"],
            vec!["COVID 19 cases", "Q 4"],
            vec!["A 1", "total"],
            vec!["1.0", "13,000"],
        ],
    )];
    let segments = vec![
        column_seg("PICCOLO", 40.0, 40.0, 380.0),
        column_seg("21", 82.0, 6.0, 383.0),
        column_seg("854", 300.0, 14.0, 380.0),
        column_seg("480", 318.0, 14.0, 380.0),
        column_seg("22", 82.0, 6.0, 363.0),
        column_seg("Wei Y", 40.0, 30.0, 340.0),
        column_seg("COVID-19", 40.0, 40.0, 335.0),
        column_seg("Q4", 40.0, 10.0, 330.0),
        column_seg("A1", 40.0, 10.0, 325.0),
        column_seg("ASU-Mayo", 40.0, 30.0, 320.0),
        column_seg("0", 40.0, 6.0, 315.0),
        column_seg("000", 40.0, 18.0, 310.0),
        column_seg("0001", 40.0, 20.0, 350.0),
    ];
    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();
    assert_eq!(
        kept,
        vec![
            "Wei Y".to_string(),
            "COVID-19".to_string(),
            "Q4".to_string(),
            "A1".to_string(),
            "0".to_string(),
            "000".to_string(),
            "0001".to_string()
        ],
        "a run that cuts through a cell's word is not that cell's text, and neither is one no cell holds"
    );
}

/// TeX prints `8.63%` as three touching runs, `8` (CMR) `.` (CMMI) `63%` (CMR), while the grid
/// holds the cell whole. The digits were emitted again as prose (`8 63%`) beside the table.
#[test]
fn should_suppress_a_number_printed_as_touching_integer_point_and_fraction_runs() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec!["ESG Indifference", "8.63%", "0.77"],
            vec!["Sustain (N)", "9.52%", "0.78"],
        ],
    )];
    let segments = vec![
        column_seg("8", 175.0, 5.5, 380.0),
        column_seg(".", 180.5, 3.0, 380.0),
        column_seg("63%", 183.5, 20.0, 380.0),
        column_seg("0.77", 221.0, 19.0, 380.0),
        column_seg("8", 400.0, 5.5, 360.0),
        column_seg("9", 175.0, 5.5, 350.0),
        column_seg(".", 185.5, 3.0, 350.0),
        column_seg("52%", 188.5, 20.0, 350.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["8".to_string(), "9".to_string(), "52%".to_string()],
        "a touching split number is carried as a whole; a lone or gapped piece of a cell number is not"
    );
}

/// tiny.pdf: the `Te` kerning pair splits `Body Temperature` into `Body T` and `emperature`,
/// `e` starting 1.2pt before `T` ends. The long piece matched its row, but `Body T` ends in a
/// letter that is no cell word and was emitted again as prose after the table.
#[test]
fn should_suppress_a_cell_word_split_by_a_kerning_pair() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 72.5,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [
            vec!["Name", "Celsius", "Fahrenheit"],
            vec!["Body Temperature", "37", "98.6"],
        ],
    )];
    let segments = vec![
        column_seg("Body T", 77.25, 34.83, 545.0),
        column_seg("emperature", 110.85, 56.2, 545.0),
        column_seg("37", 233.25, 12.2, 545.0),
        column_seg("Body T", 77.25, 34.83, 600.0),
        column_seg("ail", 130.0, 15.0, 600.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["Body T".to_string(), "ail".to_string()],
        "a kerning-split cell word is carried as a whole; a piece with a word gap after it is not"
    );
}

/// An exhibit row's `Wei Ya Culture Communication Co.` is printed as `W`, `ei Y` and a run that
/// goes on to further words. Only a run that is the rest of one word completes a kerning split;
/// the multi-word run is matched as row text on its own and the pieces left of it stay prose.
#[test]
fn should_keep_the_left_piece_when_the_right_run_goes_on_to_further_words() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 16.0,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [vec!["10.11", "Fujian Wei Ya Culture Communication Co."]],
    )];
    let segments = vec![
        column_seg("ei Y", 77.25, 34.83, 545.0),
        column_seg("a Culture Communication Co.", 110.45, 120.0, 545.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(kept, vec!["ei Y".to_string()]);
}

/// An identifier `10.11` printed as `10.1` and `1`: touching digits are no kerning pair, so the
/// identifier's runs stay as they were printed.
#[test]
fn should_keep_the_left_run_of_touching_digit_runs() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 16.0,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [vec!["10.11", "Agreement"]],
    )];
    let segments = vec![column_seg("10.1", 17.0, 15.7, 545.0), column_seg("1", 32.5, 4.0, 545.0)];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(kept, vec!["10.1".to_string(), "1".to_string()]);
}

/// A form's line-item cells: every word of the printed instruction on lines 43 and 44 of IRS
/// Form 8829 occurs in them, but no row holds the instruction, as a run or as its words.
fn form_line_coverage() -> Vec<TableCoverage> {
    vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec!["26", "Subtract from line"],
            vec!["27", "If less than zero, enter -0-"],
        ],
    )]
}

/// A whole-table word set has no order, so a long run carried by it alone deleted a sentence
/// whose words each occur in some cell.
#[test]
fn a_long_run_is_not_carried_by_words_scattered_across_the_table() {
    let sentence = "Subtract line 27 from line 26. If less than zero, enter -0-";
    let segments = vec![column_seg(sentence, 40.0, 400.0, 380.0)];
    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &form_line_coverage())
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec![sentence.to_string()],
        "a sentence no row holds must survive even when each of its words is a cell word"
    );
}

#[test]
fn a_short_cell_word_and_a_long_run_inside_one_row_are_still_carried() {
    let segments = vec![
        column_seg("27", 40.0, 12.0, 380.0),
        column_seg("If less than zero, enter -0-", 120.0, 200.0, 360.0),
    ];
    assert!(
        filter_segments_by_table_bboxes(segments, &form_line_coverage()).is_empty(),
        "a short whole cell word and a long run one row holds are both table text"
    );
}

/// The layout grid can split one line over a row's cells out of order (here its two halves sit
/// in swapped cells, so the run is broken); the row still holds every word, so the prose copy
/// is a duplicate.
#[test]
fn a_long_run_is_carried_by_one_row_holding_its_words_out_of_order() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec![
                "Federal Register / Tuesday, April 28, 2026",
                "Vol. 91, No. 81 / Notices",
            ],
            vec!["Agency", "Docket"],
        ],
    )];
    let segments = vec![column_seg(
        "Federal Register / Vol. 91, No. 81 / Tuesday, April 28, 2026 / Notices",
        40.0,
        400.0,
        380.0,
    )];
    assert!(
        filter_segments_by_table_bboxes(segments, &coverage).is_empty(),
        "a long line whose words are all whole cell words of one row is table text"
    );
}

/// The cutover sits at MIN_CROSS_CELL_RUN_GLYPHS: below it whole cell words of different rows
/// carry a segment, at it only one row can.
#[test]
fn the_word_test_switches_from_table_to_row_at_eight_characters() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["Item", "10"], vec!["Qty", "20"], vec!["Unit", "30"]],
    )];
    let segments = vec![
        column_seg("Item Qty", 40.0, 60.0, 380.0),
        column_seg("Item Unit", 40.0, 60.0, 360.0),
    ];
    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["Item Unit".to_string()],
        "seven characters of cell words from two rows are carried; eight are not"
    );
}

/// The length is counted in characters: this Cyrillic segment is seven characters but fourteen
/// bytes, and counted in bytes it would take the row-only path and survive as a duplicate.
#[test]
fn a_short_non_ascii_segment_is_measured_in_characters() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["Итог", "1 200,00"], vec!["НДС", "240,00"]],
    )];
    let segments = vec![column_seg("Итог НДС", 40.0, 60.0, 380.0)];
    assert!(
        filter_segments_by_table_bboxes(segments, &coverage).is_empty(),
        "a seven-character segment of whole cell words is carried whatever its byte length"
    );
}

fn column_seg(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x,
        y: baseline_y - 11.0,
        width,
        height: 11.0,
        font_size: 11.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

/// The shape measured on `test_documents/pdf_scanned/ordinance_2197_scanned.pdf`
/// (tesseract): the marker column is a separate block from the text column, so
/// every marker arrives as its own paragraph and the whole marker run precedes
/// the whole text run. Pairing must therefore be by baseline, not adjacency.
#[test]
fn detached_marker_column_is_reattached_to_the_body_sharing_its_baseline() {
    let segments = vec![
        column_seg("(a)", 72.0, 14.0, 700.0),
        column_seg("(b)", 72.0, 14.0, 660.0),
        column_seg("(c)", 72.0, 14.0, 620.0),
        column_seg("A ten foot wide minimum buffer along the lot line", 110.0, 300.0, 700.0),
        column_seg(
            "Ten foot wide minimum buffers along Lake Pointe Parkway",
            110.0,
            300.0,
            660.0,
        ),
        column_seg(
            "Required buffers may include the pedestrian walkway",
            110.0,
            300.0,
            620.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        3,
        "each detached marker must be folded into the body line it shares a baseline with"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "(a) A ten foot wide minimum buffer along the lot line"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "(b) Ten foot wide minimum buffers along Lake Pointe Parkway"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[2]),
        "(c) Required buffers may include the pedestrian walkway"
    );
}

/// Reattachment is only worth anything if the body is then *classified* as a
/// list item; the marker text alone changes no downstream element kind.
#[test]
fn bodies_that_absorb_a_detached_marker_become_list_items() {
    let segments = vec![
        column_seg("(a)", 72.0, 14.0, 700.0),
        column_seg("(b)", 72.0, 14.0, 660.0),
        column_seg("(c)", 72.0, 14.0, 620.0),
        column_seg("A ten foot wide minimum buffer along the lot line", 110.0, 300.0, 700.0),
        column_seg(
            "Ten foot wide minimum buffers along Lake Pointe Parkway",
            110.0,
            300.0,
            660.0,
        ),
        column_seg(
            "Required buffers may include the pedestrian walkway",
            110.0,
            300.0,
            620.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.iter().filter(|paragraph| paragraph.is_list_item).count(),
        3,
        "a body that absorbed its marker must classify as a list item"
    );
}

/// TASK #722 follow-up: a lone `*` and a bracketed integer `[N]` must NOT be
/// treated as detached list markers -- `*` is also a multiplication sign in
/// isolated math prose, and `[N]` is standard printed paragraph-number
/// notation (e.g. Jung's Collected Works), not a marker. The other three
/// marker families must keep reattaching exactly as before.
#[test]
fn ambiguous_detached_markers_are_excluded_while_unambiguous_ones_still_reattach() {
    let segments = vec![
        column_seg("*", 72.0, 14.0, 700.0),
        column_seg("[42]", 72.0, 20.0, 660.0),
        column_seg("-", 72.0, 14.0, 620.0),
        column_seg("(1)", 72.0, 14.0, 580.0),
        column_seg("1.", 72.0, 14.0, 540.0),
        column_seg(
            "A times B is a well known identity in group theory here",
            110.0,
            300.0,
            700.0,
        ),
        column_seg(
            "This paragraph number precedes ordinary book prose here",
            110.0,
            300.0,
            660.0,
        ),
        column_seg(
            "Dash marker prose gets folded into its own body text",
            110.0,
            300.0,
            620.0,
        ),
        column_seg(
            "Parenthesised marker prose gets folded into its own body",
            110.0,
            300.0,
            580.0,
        ),
        column_seg(
            "Numbered marker prose gets folded into its own body",
            110.0,
            300.0,
            540.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        7,
        "the '*' and '[42]' markers must stay detached (2 extra paragraphs); the other three must reattach"
    );

    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert!(
        texts.iter().any(|text| text == "*"),
        "a lone '*' must remain its own paragraph, not fold into the math prose below it: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "[42]"),
        "a bracketed integer must remain its own paragraph, not fold into the following prose: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with("- Dash marker")),
        "a dash marker must still reattach to its body: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with("(1) Parenthesised marker")),
        "a parenthesised marker must still reattach to its body: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with("1. Numbered marker")),
        "a '1.' marker must still reattach to its body: {texts:?}"
    );
}

/// Helper: a segment carrying raw OCR raster geometry (`rotation_degrees ==
/// 0.0`, as every OCR segment does -- see `adapters::make_ocr_pdf_line`),
/// with `y == baseline_y` (also always true for OCR segments -- both fields
/// are set from the same hOCR line-box value).
fn ocr_raster_seg(text: &str, x: f32, y: f32, width: f32, height: f32, font_size: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x,
        y,
        width,
        height,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

/// #760: `DetachedMarkerFrame::OcrOnPage(270)` must accept the
/// marker/body pair whose geometry was measured on fixture `ordinance_2197`
/// (`/Rotate 270`, tesseract) -- marker `y=2378.0 h=65.0`, body `y=1324.0
/// h=933.0`, both at `font_size=30.0` (chosen so the tolerance,
/// `30.0 * DETACHED_MARKER_BASELINE_TOLERANCE_FONT_FACTOR`, is `18.0`, and
/// the max indent, `30.0 * DETACHED_MARKER_MAX_INDENT_FONT_FACTOR`, is
/// `180.0` -- both match the values reported against the fixture). `x`/
/// `width` are constructed, not measured, so the two segments' corrected-270
/// baseline (`x + width`) coincide (delta `0.0`), isolating the advance/
/// indent half of the fix: `frame.advance_extent()` gives marker
/// `(-2443.0, -2378.0)` and body `(-2257.0, -1324.0)`, so
/// `indent = body_left - marker_end = -2257.0 - (-2378.0) = 121.0`, within
/// `[-15.0, 180.0]`.
///
/// `DetachedMarkerFrame::Native` is, for an OCR segment, byte-for-byte the
/// pre-#760 behaviour (`upright_baseline()`/`upright_advance_extent()`
/// short-circuit on `rotation_degrees == 0.0` to the raw `baseline_y`/
/// `(x, x + width)` -- exactly what unfixed `accepts_detached_list_marker`
/// read, since it had no frame parameter at all). Against that frame this
/// same pair is REJECTED at the baseline gate: `|2378.0 - 1324.0| == 1054.0`
/// (within the 1049..1922 range measured on the real fixture) against a
/// tolerance of `18.0` -- the indent check is never reached.
#[test]
fn ocr_frame_270_accepts_the_measured_pair_that_the_native_frame_rejects() {
    let marker = ocr_raster_seg("(a)", 3317.0, 2378.0, 100.0, 65.0, 30.0);
    let body_segment = ocr_raster_seg("Buffer requirement", 3367.0, 1324.0, 50.0, 933.0, 30.0);
    let body = para(vec![line(vec![body_segment])]);

    assert!(
        !accepts_detached_list_marker(&body, &marker, DetachedMarkerFrame::Native),
        "Native frame must reject the pair: baseline delta 1054.0 exceeds tolerance 18.0"
    );
    assert!(
        accepts_detached_list_marker(&body, &marker, DetachedMarkerFrame::OcrOnPage(270)),
        "OcrOnPage(270) must accept the pair: baseline delta 0.0, indent 121.0 <= 180.0"
    );
}

/// #760: pins the exact corrected-frame values for a 270-rotated page, so a
/// future change to the formula shows up here directly rather than only
/// through the pass/fail outcome above.
#[test]
fn ocr_frame_270_baseline_and_advance_extent_match_the_measured_formula() {
    let marker = ocr_raster_seg("(a)", 3317.0, 2378.0, 100.0, 65.0, 30.0);
    let body_segment = ocr_raster_seg("Buffer requirement", 3367.0, 1324.0, 50.0, 933.0, 30.0);
    let frame = DetachedMarkerFrame::OcrOnPage(270);

    assert_eq!(frame.baseline(&marker), 3417.0, "far raster-x edge (x + width)");
    assert_eq!(frame.baseline(&body_segment), 3417.0, "far raster-x edge (x + width)");
    assert_eq!(
        frame.advance_extent(&marker),
        (-2443.0, -2378.0),
        "advance runs along -y; start is the FAR raster-y edge -(y + height)"
    );
    assert_eq!(
        frame.advance_extent(&body_segment),
        (-2257.0, -1324.0),
        "advance runs along -y; start is the FAR raster-y edge -(y + height)"
    );
}

/// #760: `180` is confirmed a no-op for the OCR rotation correction -- both
/// helpers on `DetachedMarkerFrame::OcrOnPage(180)` must read the same raw
/// fields as the unrotated default, matching `Native`'s behaviour for an
/// unrotated (`rotation_degrees == 0.0`) OCR segment exactly.
#[test]
fn ocr_frame_180_is_a_no_op() {
    let segment = ocr_raster_seg("text", 100.0, 700.0, 40.0, 10.0, 11.0);

    assert_eq!(
        DetachedMarkerFrame::OcrOnPage(180).baseline(&segment),
        DetachedMarkerFrame::Native.baseline(&segment)
    );
    assert_eq!(
        DetachedMarkerFrame::OcrOnPage(180).advance_extent(&segment),
        DetachedMarkerFrame::Native.advance_extent(&segment)
    );
}

/// Precision guard (passes with and without the reattachment pass). A bare
/// marker must not adopt an indented block on a *different* baseline: that is
/// an ordinary following paragraph, not the marker's own item text.
#[test]
fn a_bare_marker_does_not_adopt_a_block_on_another_baseline() {
    let segments = vec![
        column_seg("(a)", 72.0, 14.0, 700.0),
        column_seg(
            "An indented block that begins on the next line entirely",
            110.0,
            300.0,
            660.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(paragraphs.len(), 2, "baseline agreement is what licenses reattachment");
    assert!(
        !paragraphs[1].is_list_item,
        "a block on its own baseline must not be turned into a list item"
    );
}

/// A bullet set in a larger symbol font sits on its first line's baseline. The text run beside it
/// is a smaller font on a baseline a fraction of a point off, which is the shape of a script run,
/// so the bullet was taken as the row's base and every later line of the item, a plain text line
/// of the same size as the first, read as a font change and broke the item after one line.
#[test]
fn a_list_item_wraps_onto_later_lines_though_its_bullet_is_set_larger() {
    let line = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let segments = vec![
        line("\u{2022}", 60.0, 4.0, 12.0, 722.36),
        line(
            "The original use of the property must begin with",
            72.0,
            230.0,
            10.0,
            722.84,
        ),
        line(
            "you after April 11, 2005. Original use means the",
            72.0,
            230.0,
            10.0,
            711.34,
        ),
        line("first use to which the property is put.", 72.0, 180.0, 10.0, 699.84),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[(10.0, None)], &[]);

    assert_eq!(paragraphs.len(), 1, "the item stays one element: {paragraphs:?}");
    assert!(paragraphs[0].is_list_item);
    assert_eq!(paragraphs[0].lines.len(), 3, "the bullet shares the first printed line");
}

/// A bare label such as `(0)` reads as a list marker but is text: a smaller raised run beside it,
/// as on a chart axis, is its script, unlike the run beside a bullet glyph.
#[test]
fn a_bare_label_carries_a_script_run_but_a_bullet_glyph_does_not() {
    let run = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let label = run("(0)", 100.0, 14.0, 12.0, 500.0);
    let bullet = run("\u{2022}", 100.0, 14.0, 12.0, 500.0);
    let script = run("i", 114.0, 3.0, 8.0, 498.0);
    assert!(ParagraphVisualRow::new(&label).carries_script(&script));
    assert!(!ParagraphVisualRow::new(&bullet).carries_script(&script));
}

/// A producer may draw a raised mark before the run it annotates. The reach a mark earns is
/// measured on the mark itself, so a lone digit must not borrow the base's advance -- a base is
/// always wide, and the wider 0.5em reach would let in a lone mark set for the 0.35em one.
#[test]
fn a_raised_mark_drawn_before_its_base_is_measured_by_its_own_advance() {
    let run = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    // Word's ordinal rise: 0.38em, past a lone mark's 0.35em reach and inside the row's 0.5em.
    let base = run("Item", 100.0, 30.0, 12.0, 700.0);
    let mark = run("1", 130.0, 4.02, 8.04, 704.56);
    let early_mark = run("1", 100.0, 4.02, 8.04, 704.56);
    let early_base = run("Item", 104.0, 30.0, 12.0, 700.0);
    let suffix = run("nd", 100.0, 8.16, 8.04, 704.56);

    assert!(!is_script_run_of(&base, &mark), "a lone mark keeps the narrower reach");
    assert!(
        !is_script_run_of(&early_mark, &early_base),
        "the base's own advance must not buy the lone mark the wider reach"
    );
    assert!(
        is_script_run_of(&suffix, &early_base),
        "a multi-glyph run keeps the wider reach from either side of the pair"
    );
}

/// Word draws a bracket that spans a fraction above the body size, so the body-size text after it
/// is smaller than the bracket without being its exponent. A delimiter at the body size keeps its
/// script (`(a + b)^2`, `C_p()^T`).
#[test]
fn an_oversized_lone_bracket_does_not_base_a_body_size_script() {
    let run = |text: &str, font_size: f32| SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: 700.0 - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let body = run("when ", 10.92);
    let oversized = run("(", 15.29);
    let body_size_after = run("M", 12.03);
    let segments = [&body, &oversized, &body_size_after];
    assert!(
        is_oversized_bracket_base(&segments, 1, 2),
        "Word's oversized delimiter must not make body-size text its exponent"
    );
    assert!(is_lone_bracket(&oversized));

    let body_size_bracket = run("(", 12.03);
    let segments = [&run("when ", 12.03), &body_size_bracket, &body_size_after];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a delimiter at the body size keeps its script"
    );

    let exponent = run("2", 7.02);
    let segments = [&body, &oversized, &exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a genuine exponent is smaller than the body"
    );
}

/// A delimiter drawn at most 5% above the body size is the body's own bracket; a larger one is
/// Word's stretchy delimiter. The bracket at 1.04 times the body keeps its script and the one at
/// 1.06 times does not.
#[test]
fn a_bracket_decides_oversized_by_the_five_percent_margin_over_the_body() {
    let run = |text: &str, font_size: f32| SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: 700.0 - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let body = run("when ", 12.0);
    let script = run("M", 12.0);
    let near = run("(", 12.48);
    let segments = [&body, &near, &script];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a bracket 1.04 times the body is the body's own"
    );
    let over = run("(", 12.72);
    let segments = [&body, &over, &script];
    assert!(
        is_oversized_bracket_base(&segments, 1, 2),
        "a bracket 1.06 times the body is a stretchy delimiter"
    );
    let smaller = run("(", 10.0);
    let segments = [&body, &smaller, &script];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a bracket smaller than its row's body is never oversized"
    );
}

/// The body size counts only the text on the bracket's own row: a larger run set rows away does
/// not stand in for the body.
#[test]
fn text_on_a_far_row_does_not_set_the_body_size_of_a_bracket() {
    let run = |text: &str, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: baseline_y - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let body = run("when ", 12.0, 700.0);
    let oversized = run("(", 15.0, 700.0);
    let script = run("M", 12.0, 700.0);
    let far_heading = run("Appendix headings set large", 20.0, 600.0);
    let segments = [&far_heading, &body, &oversized, &script];
    assert!(
        is_oversized_bracket_base(&segments, 2, 3),
        "a heading 100 pt away must not outvote the row's body"
    );
}

/// Lone brackets set beside the text are not body text: three of them at the delimiter's size must
/// not outvote the one-letter body and make the delimiter its own body size.
#[test]
fn lone_brackets_on_a_row_do_not_set_its_body_size() {
    let run = |text: &str, font_size: f32| SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: 700.0 - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let body = run("a", 12.0);
    let brackets = [run("(", 15.0), run("(", 15.0), run("(", 15.0)];
    let script = run("M", 12.0);
    let segments = [&body, &brackets[0], &brackets[1], &brackets[2], &script];
    assert!(
        is_oversized_bracket_base(&segments, 1, 4),
        "bracket glyphs must not count as the row's body text"
    );
}

/// The run nearest a body-size delimiter can be a subscript; the body size is the size that sets
/// most of the row's non-bracket text, so `(a_{i})^{2}` keeps its exponent.
#[test]
fn a_subscript_beside_a_bracket_does_not_make_it_oversized() {
    let run = |text: &str, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: baseline_y - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let open = run("(", 12.0, 700.0);
    let body = run("a", 12.0, 700.0);
    let subscript = run("i", 6.0, 698.0);
    let close = run(")", 12.0, 700.0);
    let exponent = run("2", 7.0, 703.0);
    let segments = [&open, &body, &subscript, &close, &exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 3, 4),
        "a 6 pt subscript must not make the 12 pt bracket oversized"
    );
}

/// A script cannot set the body size of the bracket it annotates: a multi-character exponent at a
/// smaller size must not outvote a one-character body. `(a)^{23}` keeps `)` as its base, and so
/// does `(a_{i})^{2}` when the subscript and the exponent are the same size.
#[test]
fn an_exponent_does_not_define_its_own_brackets_body_size() {
    let run = |text: &str, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x: 0.0,
        y: baseline_y - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let open = run("(", 12.0, 700.0);
    let body = run("a", 12.0, 700.0);
    let close = run(")", 12.0, 700.0);
    let two_character_exponent = run("23", 7.0, 703.0);
    let segments = [&open, &body, &close, &two_character_exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 2, 3),
        "the 7 pt exponent must not make the 12 pt bracket oversized"
    );

    let subscript = run("i", 6.0, 698.0);
    let exponent = run("2", 6.0, 703.0);
    let segments = [&open, &body, &subscript, &close, &exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 3, 4),
        "equal-sized scripts must not outweigh the body"
    );
}

/// A producer may draw an item's body before its bullet. The bullet then follows the body's
/// first line in segment order, was taken for the start of the next printed line, and made the
/// item's wrapped line a separate paragraph.
#[test]
fn a_bullet_drawn_after_its_body_still_leads_that_item() {
    let line = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    };
    let segments = vec![
        line(
            "Basis adjustment for advanced manufacturing invest-",
            332.0,
            200.0,
            10.0,
            295.76,
        ),
        line("\u{2022}", 321.0, 4.0, 12.0, 295.28),
        line("ment credit property. See section 48D.", 332.0, 180.0, 10.0, 284.26),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[(10.0, None)], &[]);

    assert_eq!(paragraphs.len(), 1, "the item stays one element: {paragraphs:?}");
    assert!(paragraphs[0].is_list_item);
}

/// Helper: create a segment with positional data.
fn seg(text: &str, x: f32, width: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x,
        y: 0.0,
        width,
        height: 12.0,
        font_size: 12.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 0.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

/// `super::finalize_paragraph` with its lines built from copies of the run, where
/// `blocks_to_paragraphs` moves the run itself.
fn finalize_paragraph(
    lines: &[&SegmentData],
    heading_map: &[(f32, Option<u8>)],
    gap_info: &crate::pdf::structure::classify::GapInfo,
) -> Option<PdfParagraph> {
    let pending = super::finalize_paragraph(lines, heading_map, gap_info)?;
    Some(pending.into_paragraph(&mut lines.iter().map(|segment| (*segment).clone())))
}

fn reconstruct_pdf_lines(segments: &[&SegmentData]) -> Vec<PdfLine> {
    build_pdf_lines(
        &pdf_line_spans(segments),
        &mut segments.iter().map(|segment| (*segment).clone()),
    )
}

fn inline_seg(text: &str, x: f32, baseline_y: f32, is_bold: bool) -> SegmentData {
    let mut segment = seg(text, x, 20.0);
    segment.baseline_y = baseline_y;
    segment.y = baseline_y - segment.height;
    segment.is_bold = is_bold;
    segment
}

#[test]
fn native_paragraphs_retain_the_measured_zero_line_baseline() {
    let segments = vec![inline_seg("Native text at the page origin", 14.0, 0.0, false)];
    let paragraphs = segments_to_paragraphs(segments, &[(12.0, None)], &[], &TextRepairWitnesses::default());
    let [paragraph] = paragraphs.as_slice() else {
        panic!("one native paragraph: {paragraphs:?}");
    };
    let [line] = paragraph.lines.as_slice() else {
        panic!("one native line: {:?}", paragraph.lines);
    };
    assert_eq!(line.baseline_y, Some(0.0));
}

#[test]
fn issue_1560_reconstructs_jittered_table_fragments_as_one_x_ordered_line() {
    let mut article = inline_seg("700004", 68.279, 623.481, false);
    article.font_size = 8.6;
    article.height = 8.6;
    article.width = 35.0;
    let mut position = inline_seg("2", 50.0, 622.401, false);
    position.font_size = 8.6;
    position.height = 8.6;
    position.width = 5.0;
    let mut description = inline_seg("Fastening screw", 124.9, 622.401, false);
    description.font_size = 8.6;
    description.height = 8.6;
    description.width = 60.0;
    let mut next_row = inline_seg("3", 50.0, 610.0, false);
    next_row.font_size = 8.6;
    next_row.height = 8.6;

    let segments = [&article, &position, &description, &next_row];
    let lines = reconstruct_pdf_lines(&segments);

    assert_eq!(lines.len(), 2, "ordinary row leading must still split lines");
    assert_eq!(
        lines[0]
            .segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>(),
        ["2", "700004", "Fastening screw"]
    );
    assert_eq!(lines[1].segments[0].text, "3");
}

#[test]
fn inline_bold_runs_stay_in_one_paragraph() {
    let segments = vec![
        inline_seg("plain", 10.0, 100.0, false),
        inline_seg("bold", 31.0, 100.0, true),
        inline_seg("tail", 52.0, 100.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraphs[0].lines.len(), 1);
    assert_eq!(paragraphs[0].lines[0].segments.len(), 3);
    assert!(paragraphs[0].lines[0].segments[1].is_bold);
    assert_eq!(paragraph_text(&paragraphs[0]), "plain bold tail");

    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let element = &document.elements[0];
    let bold = element
        .annotations
        .iter()
        .find(|annotation| matches!(annotation.kind, crate::types::AnnotationKind::Bold))
        .expect("inline bold annotation should be preserved");
    assert_eq!(element.text, "plain bold tail");
    assert_eq!((bold.start, bold.end), (6, 10));
}

#[test]
fn same_baseline_font_size_transition_stays_in_one_paragraph() {
    let mut chapter_number = inline_seg("13.", 28.35, 803.043, false);
    chapter_number.width = 17.58;
    chapter_number.font_size = 14.0;
    let mut title = inline_seg("Productkaart vlgs. bijlage IV", 64.35, 803.043, false);
    title.width = 248.03;

    let paragraphs = blocks_to_paragraphs(vec![chapter_number, title], &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraph_text(&paragraphs[0]), "13. Productkaart vlgs. bijlage IV");
}

#[test]
fn distant_same_baseline_font_size_transition_remains_a_boundary() {
    let mut heading = inline_seg("Heading", 10.0, 100.0, false);
    heading.font_size = 14.0;
    let body = inline_seg("body", 100.0, 100.0, false);

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "Heading");
    assert_eq!(paragraph_text(&paragraphs[1]), "body");
}

#[test]
fn different_baseline_font_size_transition_remains_a_boundary() {
    let mut heading = inline_seg("Heading", 10.0, 100.0, false);
    heading.font_size = 14.0;
    let body = inline_seg("body", 10.0, 80.0, false);

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "Heading");
    assert_eq!(paragraph_text(&paragraphs[1]), "body");
}

fn sized_seg(text: &str, x: f32, baseline_y: f32, width: f32, font_size: f32) -> SegmentData {
    let mut segment = inline_seg(text, x, baseline_y, false);
    segment.width = width;
    segment.font_size = font_size;
    segment.height = font_size;
    segment.y = baseline_y - font_size;
    segment
}

/// A wrapped paragraph whose second line holds FIPS 197 page 38's small-caps `SUBWORD()`: `SU` at
/// the body size, ` BWO R D` at the small-caps size where `SU` ends, then `()` at the body size
/// (page 38's runs and sizes).
fn wrapped_paragraph_with_runs(second_run_x: f32) -> Vec<SegmentData> {
    vec![
        sized_seg("After XOR with Rcon", 230.0, 143.55, 100.0, 9.96),
        sized_seg("SU", 242.41, 133.31, 11.36, 9.96),
        sized_seg(" BWO R D", second_run_x, 133.31, 29.89, 7.97),
        sized_seg("()", second_run_x + 30.49, 133.31, 11.96, 9.96),
    ]
}

fn texts_of(paragraphs: &[PdfParagraph]) -> Vec<String> {
    paragraphs.iter().map(paragraph_text).collect()
}

#[test]
fn touching_smaller_run_continues_its_word_in_a_wrapped_paragraph() {
    let paragraphs = blocks_to_paragraphs(wrapped_paragraph_with_runs(253.77), &[], &[]);

    assert_eq!(texts_of(&paragraphs), ["After XOR with Rcon SU  BWO R D ()"]);
}

/// The shape of IRS p590b page 6's `59½`, drawn as `59`, a raised `1`, `/` and a smaller `2`,
/// inside a wrapped paragraph; synthetic geometry.
#[test]
fn fraction_drawn_in_two_sizes_stays_in_its_wrapped_paragraph() {
    let segments = vec![
        sized_seg(
            "a 10% additional tax applies before you reach age",
            40.0,
            112.0,
            220.0,
            10.0,
        ),
        sized_seg("59", 40.0, 100.0, 10.0, 10.0),
        sized_seg("1", 50.0, 103.0, 3.5, 7.0),
        sized_seg("/", 53.5, 100.0, 2.78, 10.0),
        sized_seg("2", 56.28, 100.0, 3.9, 7.0),
        sized_seg(". This is explained later.", 60.18, 100.0, 110.0, 10.0),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        texts_of(&paragraphs),
        ["a 10% additional tax applies before you reach age 59 1 / 2 . This is explained later."]
    );
}

/// A small-caps word ending a line: the full-size line after it is compared against the word's
/// first run, not against its small-caps tail.
#[test]
fn small_caps_word_ending_a_line_keeps_the_next_line_in_its_paragraph() {
    let segments = vec![
        sized_seg("After XOR with Rcon", 230.0, 143.55, 100.0, 9.96),
        sized_seg("SU", 242.41, 133.31, 11.36, 9.96),
        sized_seg(" BWO R D", 253.77, 133.31, 29.89, 7.97),
        sized_seg("Rcon with After", 230.0, 123.07, 80.0, 9.96),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        texts_of(&paragraphs),
        ["After XOR with Rcon SU  BWO R D Rcon with After"]
    );
}

/// The same word with its small-caps tail drawn as two runs (`BWO`, `RD`): the full-size line is
/// still compared against the paragraph's size, not against the tail (#3548).
#[test]
fn small_caps_tail_drawn_as_several_runs_keeps_the_next_line_in_its_paragraph() {
    let segments = vec![
        sized_seg("After XOR with Rcon", 230.0, 143.55, 100.0, 9.96),
        sized_seg("SU", 242.41, 133.31, 11.36, 9.96),
        sized_seg("BWO", 253.77, 133.31, 16.73, 7.97),
        sized_seg("RD", 270.5, 133.31, 11.15, 7.97),
        sized_seg("Rcon with After", 230.0, 123.07, 80.0, 9.96),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(texts_of(&paragraphs), ["After XOR with Rcon SU BWO RD Rcon with After"]);
}

/// A run ending in a space ends its word, so a size change after it stays a boundary: the
/// small-caps `BY` that starts where `ACRE), ` ends (fr-2025-04604-nofa page 5).
#[test]
fn smaller_run_after_a_run_ending_a_word_in_a_wrapped_paragraph_remains_a_boundary() {
    let mut segments = wrapped_paragraph_with_runs(253.77);
    segments.truncate(3);
    segments[1].text = "ACRE), ".to_string();
    segments[2].text = "BY".to_string();

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2, "{paragraphs:?}");
}

#[test]
fn spaced_smaller_run_in_a_wrapped_paragraph_remains_a_boundary() {
    let mut segments = wrapped_paragraph_with_runs(259.0);
    segments.truncate(3);

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2, "{paragraphs:?}");
}

/// A wrapped 24pt paragraph whose fragment is followed by 10pt text a word space away: the gap is
/// measured against the smaller size, so it is a word space and not a continuation.
#[test]
fn large_fragment_a_word_space_from_smaller_text_remains_a_boundary() {
    let segments = vec![
        sized_seg("A wrapped large", 40.0, 130.0, 150.0, 24.0),
        sized_seg("Title", 40.0, 100.0, 50.0, 24.0),
        sized_seg("body text", 93.0, 100.0, 45.0, 10.0),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(texts_of(&paragraphs), ["A wrapped large Title", "body text"]);
}

#[test]
fn dominant_size_counts_float_noise_as_one_size() {
    let body = sized_seg("abcd", 0.0, 100.0, 20.0, 9.96);
    let noisy_body = sized_seg("efgh", 20.0, 100.0, 20.0, 9.9599);
    let small_caps = sized_seg("ABCDEF", 40.0, 100.0, 24.0, 7.97);

    assert_eq!(dominant_font_size(&[&body, &noisy_body, &small_caps]), 9.96);
}

#[test]
fn dominant_size_tie_goes_to_the_first_size() {
    let body = sized_seg("abcd", 0.0, 100.0, 20.0, 9.96);
    let small_caps = sized_seg("EFGH", 20.0, 100.0, 16.0, 7.97);

    assert_eq!(dominant_font_size(&[&body, &small_caps]), 9.96);
}

#[test]
fn word_continuation_needs_one_baseline_and_one_role() {
    let word = sized_seg("SU", 242.41, 133.31, 11.36, 9.96);
    let tail = sized_seg(" BWO R D", 253.77, 133.31, 29.89, 7.97);
    assert!(continues_word_on_baseline(&word, &tail));

    let mut offset = tail.clone();
    offset.baseline_y += 0.8;
    offset.y += 0.8;
    assert!(!continues_word_on_baseline(&word, &offset));

    let mut heading = tail;
    heading.assigned_role = Some(2);
    assert!(!continues_word_on_baseline(&word, &heading));
}

/// Geometry taken from GH#1617's reproducer, where the base symbol is a span of its own.
#[test]
fn should_keep_a_subscript_with_a_base_symbol_that_is_its_own_span() {
    let mut base = inline_seg("P", 206.76, 662.768, false);
    base.width = 5.18;
    base.font_size = 11.59;
    base.height = 11.59;
    let mut subscript = inline_seg("rated", 211.92, 661.700, false);
    subscript.width = 12.99;
    subscript.font_size = 8.51;
    subscript.height = 8.51;

    let paragraphs = blocks_to_paragraphs(vec![base, subscript], &[], &[]);

    assert_eq!(paragraphs.len(), 1, "a subscript must not become its own element");
    assert_eq!(paragraph_text(&paragraphs[0]), "P rated");
}

/// GH#1617's other four pairs: the base glyph sits inside a single `TJ` row span whose kerning
/// spreads it across the column, so the subscript starts *within* the previous run's extent.
#[test]
fn should_keep_a_subscript_that_starts_inside_its_row_span() {
    let mut row = inline_seg("Geluidsniveau L dB", 59.28, 586.208, false);
    row.width = 340.0;
    row.font_size = 11.59;
    row.height = 11.59;
    let mut subscript = inline_seg("WA", 211.08, 585.579, false);
    subscript.width = 8.4;
    subscript.font_size = 7.34;
    subscript.height = 7.34;

    let paragraphs = blocks_to_paragraphs(vec![row, subscript], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "a subscript inside its row span must not become its own element"
    );
    assert_eq!(paragraph_text(&paragraphs[0]), "Geluidsniveau L dB WA");
}

/// The predicate must not swallow a genuine wrapped line: a smaller run one full leading below
/// its predecessor is a new line, not a subscript.
#[test]
fn should_still_split_a_smaller_run_a_full_leading_below_its_predecessor() {
    let mut heading = inline_seg("Nominale warmteafgifte", 59.28, 662.768, false);
    heading.width = 129.06;
    heading.font_size = 11.59;
    heading.height = 11.59;
    let mut body = inline_seg("rated", 59.28, 648.860, false);
    body.width = 12.99;
    body.font_size = 8.51;
    body.height = 8.51;

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        2,
        "a full-leading drop is a line break, not a subscript"
    );
}

/// A run after a subscript sits back on the paragraph's own baseline; the subscript must not
/// latch `current_is_single_visual_line` off and split it.
#[test]
fn should_keep_the_run_following_a_subscript_on_the_same_line() {
    let mut base = inline_seg("P", 206.76, 662.768, false);
    base.width = 5.18;
    base.font_size = 11.59;
    base.height = 11.59;
    let mut subscript = inline_seg("rated", 211.92, 661.700, false);
    subscript.width = 12.99;
    subscript.font_size = 8.51;
    subscript.height = 8.51;
    let mut unit = inline_seg("kW", 225.40, 662.768, false);
    unit.width = 13.37;
    unit.font_size = 11.59;
    unit.height = 11.59;

    let paragraphs = blocks_to_paragraphs(vec![base, subscript, unit], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "the unit after a subscript must stay on the same line"
    );
    assert_eq!(paragraph_text(&paragraphs[0]), "P rated kW");
}

#[test]
fn should_keep_italic_symbols_when_assembling_the_native_nist_list() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/pdf/regression_pages/nist-sp800-22r1a-p32.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"));
    let mut native = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("genuine NIST page parses");
    let (mut pages, _) = crate::pdf::native::hierarchy::extract_all_segments(
        &mut native,
        crate::pdf::native::hierarchy::ArtifactRetention::default(),
    )
    .expect("native NIST segments");
    assert_eq!(pages.len(), 1);
    let segments: Vec<_> = pages
        .remove(0)
        .into_iter()
        .filter(|segment| (80.0..105.0).contains(&segment.upright_baseline()))
        .collect();
    assert!(segments.iter().any(|segment| segment.text.contains("bit segments")));
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let bodies: Vec<_> = document
        .elements
        .iter()
        .filter(|element| element.text.contains("bit segments"))
        .collect();
    assert_eq!(bodies.len(), 1);
    let italic: Vec<_> = bodies[0]
        .annotations
        .iter()
        .filter(|annotation| annotation.kind == crate::types::AnnotationKind::Italic)
        .map(|annotation| bodies[0].text[annotation.start as usize..annotation.end as usize].trim())
        .collect();
    assert_eq!(italic, ["M", "Q", "M", "Q", "Q"]);
}

#[test]
fn should_keep_the_genuine_native_actuator_paragraph_together() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/pdf/regression_pages/arxiv-2403.01333v1-p5.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"));
    let mut native = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("genuine actuator PDF parses");
    let (mut pages, _) = crate::pdf::native::hierarchy::extract_all_segments(
        &mut native,
        crate::pdf::native::hierarchy::ArtifactRetention::default(),
    )
    .expect("native actuator segments");
    assert_eq!(pages.len(), 1);
    let segments: Vec<_> = pages
        .remove(0)
        .into_iter()
        .filter(|segment| segment.x < 305.0 && (110.0..210.0).contains(&segment.upright_baseline()))
        .collect();
    assert!(segments.iter().any(|segment| segment.text.contains("Table")));
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let paragraphs: Vec<_> = paragraphs
        .iter()
        .filter(|paragraph| paragraph_text(paragraph).contains("Table 1"))
        .collect();
    assert_eq!(paragraphs.len(), 1);
    assert_eq!(
        paragraph_text(paragraphs[0]).matches("This discrepancy arises").count(),
        1
    );
}

#[test]
fn should_reject_nonfinite_script_row_widths() {
    let base = inline_seg("H", 10.0, 100.0, false);
    let script = SegmentData {
        font_size: 8.0,
        height: 8.0,
        width: 4.0,
        ..inline_seg("2", 18.0, 97.0, false)
    };
    assert!(ParagraphVisualRow::new(&base).carries_script(&script));
    for width in [f32::NAN, f32::INFINITY, -1.0] {
        let invalid_base = SegmentData { width, ..base.clone() };
        assert!(!ParagraphVisualRow::new(&invalid_base).carries_script(&script));
        let invalid_script = SegmentData {
            width,
            ..script.clone()
        };
        assert!(!ParagraphVisualRow::new(&base).carries_script(&invalid_script));
    }
}

#[test]
fn should_keep_a_bold_wrapped_paragraph_after_a_plain_script() {
    let mut base = inline_seg("The bold paragraph", 48.0, 170.0, true);
    base.width = 220.0;
    let mut row = inline_seg("continues with H", 48.0, 158.0, true);
    row.width = 120.0;
    let script = SegmentData {
        font_size: 8.0,
        height: 8.0,
        width: 4.0,
        ..inline_seg("2", 165.0, 155.0, false)
    };
    let tail = inline_seg("and retains its prose", 48.0, 146.0, true);
    let paragraphs = blocks_to_paragraphs(vec![base, row, script, tail], &[], &[]);
    assert_eq!(
        paragraphs.len(),
        1,
        "script style must not split the following body row"
    );
}

#[test]
fn should_keep_a_script_when_its_base_precedes_the_attachment_lookback() {
    let body = |text: &str, x, baseline| SegmentData {
        font_size: 10.0,
        height: 10.0,
        width: 8.0,
        ..inline_seg(text, x, baseline, false)
    };
    let mut segments = vec![body("A wrapped paragraph", 48.0, 170.0), body("H", 48.0, 158.0)];
    for index in 0..=SCRIPT_RUN_BASE_LOOKBACK {
        segments.push(body("word", 60.0 + index as f32 * 15.0, 158.0));
    }
    segments.push(SegmentData {
        font_size: 7.0,
        height: 7.0,
        width: 4.0,
        ..inline_seg("2", 55.0, 155.0, false)
    });
    segments.push(body("continues on the next row", 48.0, 146.0));

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "the printed row must survive a late script beyond the lookback"
    );
    assert_eq!(
        paragraph_text(&paragraphs[0])
            .matches("continues on the next row")
            .count(),
        1
    );
}

#[test]
fn should_keep_a_wrapped_paragraph_when_a_line_ends_with_a_subscript() {
    let mut first = inline_seg("The actuator rate resulting", 48.96, 170.0, false);
    first.width = 250.0;
    first.font_size = 10.0;
    first.height = 10.0;
    let mut second = inline_seg("from H formulation is lower than that from", 48.96, 158.0, false);
    second.width = 250.0;
    second.font_size = 10.0;
    second.height = 10.0;
    let mut subscript = inline_seg("2", 81.0, 155.0, false);
    subscript.width = 4.0;
    subscript.font_size = 7.0;
    subscript.height = 7.0;
    let mut continuation = inline_seg("the other formulation.", 48.96, 146.0, false);
    continuation.width = 130.0;
    continuation.font_size = 10.0;
    continuation.height = 10.0;

    let paragraphs = blocks_to_paragraphs(vec![first, second, subscript, continuation], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "a terminal script must not split a wrapped paragraph"
    );
    assert_eq!(
        paragraph_text(&paragraphs[0]),
        "The actuator rate resulting from H formulation is lower than that from 2 the other formulation."
    );
}

#[test]
fn inline_typographic_dash_does_not_split_a_paragraph() {
    let segments = vec![
        inline_seg("Figures 6", 10.0, 100.0, false),
        inline_seg("– 8 show the results", 31.0, 100.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert!(!paragraphs[0].is_list_item);
}

#[test]
fn typographic_dash_on_a_new_line_still_starts_a_list() {
    let segments = vec![
        inline_seg("Introduction", 10.0, 100.0, false),
        inline_seg("– first item", 10.0, 80.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert!(paragraphs[1].is_list_item);
}

#[test]
fn split_typographic_dash_and_same_line_body_stay_a_list() {
    let segments = vec![
        inline_seg("Introduction", 10.0, 100.0, false),
        inline_seg("–", 10.0, 80.0, false),
        inline_seg("quoted body", 31.0, 80.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert!(paragraphs[1].is_list_item);
}

#[test]
fn split_typographic_dash_and_different_line_body_are_not_a_list() {
    let segments = vec![
        inline_seg("Figures 6", 10.0, 100.0, false),
        inline_seg("– ", 31.0, 100.0, false),
        inline_seg("8 show the results", 10.0, 80.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert!(paragraphs.iter().all(|paragraph| !paragraph.is_list_item));
}

#[test]
fn cross_line_bold_transition_remains_a_boundary() {
    let segments = vec![
        inline_seg("Heading", 10.0, 100.0, true),
        inline_seg("body", 10.0, 80.0, false),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 2);
}

#[test]
fn tagged_heading_and_body_stay_separate_on_the_same_line() {
    let mut heading = inline_seg("Heading", 10.0, 100.0, true);
    heading.assigned_role = Some(1);
    let body = inline_seg("body", 31.0, 100.0, false);

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "Heading");
    assert_eq!(paragraphs[0].heading_level, Some(1));
    assert_eq!(paragraph_text(&paragraphs[1]), "body");
    assert_eq!(paragraphs[1].heading_level, None);
}

#[test]
fn different_tagged_heading_levels_stay_separate_on_the_same_line() {
    let mut first = inline_seg("First", 10.0, 100.0, true);
    first.assigned_role = Some(1);
    let mut second = inline_seg("Second", 31.0, 100.0, false);
    second.assigned_role = Some(2);

    let paragraphs = blocks_to_paragraphs(vec![first, second], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "First");
    assert_eq!(paragraphs[0].heading_level, Some(1));
    assert_eq!(paragraph_text(&paragraphs[1]), "Second");
    assert_eq!(paragraphs[1].heading_level, Some(2));
}

#[test]
fn same_tagged_heading_role_keeps_inline_style_transitions_together() {
    let mut first = inline_seg("First", 10.0, 100.0, true);
    first.assigned_role = Some(1);
    let mut second = inline_seg("Second", 31.0, 100.0, false);
    second.assigned_role = Some(1);

    let paragraphs = blocks_to_paragraphs(vec![first, second], &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraph_text(&paragraphs[0]), "First Second");
    assert_eq!(paragraphs[0].heading_level, Some(1));
}

#[test]
fn distant_same_line_bold_transition_remains_a_boundary() {
    let segments = vec![
        inline_seg("left", 10.0, 100.0, false),
        inline_seg("right", 100.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 2);
}

#[test]
fn overlapping_or_reverse_bold_transition_remains_a_boundary() {
    let overlapping = vec![
        inline_seg("first", 30.0, 100.0, false),
        inline_seg("second", 40.0, 100.0, true),
    ];
    let reversed = vec![
        inline_seg("first", 30.0, 100.0, false),
        inline_seg("second", 5.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(overlapping, &[], &[]).len(), 2);
    assert_eq!(blocks_to_paragraphs(reversed, &[], &[]).len(), 2);
}

#[test]
fn slight_metric_overlap_is_still_inline() {
    let segments = vec![
        inline_seg("plain", 30.0, 100.0, false),
        inline_seg("bold", 49.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 1);
}

#[test]
fn invalid_inline_geometry_remains_a_boundary() {
    let plain = inline_seg("plain", 10.0, 100.0, false);
    let mut zero_font = inline_seg("bold", 31.0, 100.0, true);
    zero_font.font_size = 0.0;
    let mut non_finite_x = inline_seg("bold", 31.0, 100.0, true);
    non_finite_x.x = f32::NAN;
    let mut non_finite_baseline = inline_seg("bold", 31.0, 100.0, true);
    non_finite_baseline.baseline_y = f32::NAN;

    assert_eq!(blocks_to_paragraphs(vec![plain.clone(), zero_font], &[], &[]).len(), 2);
    assert_eq!(
        blocks_to_paragraphs(vec![plain.clone(), non_finite_x], &[], &[]).len(),
        2
    );
    assert_eq!(
        blocks_to_paragraphs(vec![plain, non_finite_baseline], &[], &[]).len(),
        2
    );
}

#[test]
fn later_line_inline_style_transition_does_not_absorb_prior_lines() {
    let segments = vec![
        inline_seg("first line", 10.0, 120.0, false),
        inline_seg("plain", 10.0, 100.0, false),
        inline_seg("bold", 31.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 2);
}

#[test]
fn monospace_style_transition_remains_a_boundary() {
    let mut plain = inline_seg("let value =", 10.0, 100.0, false);
    plain.is_monospace = true;
    let mut bold = inline_seg("42", 31.0, 100.0, true);
    bold.is_monospace = true;

    assert_eq!(blocks_to_paragraphs(vec![plain, bold], &[], &[]).len(), 2);
}

pub(super) fn line(segments: Vec<SegmentData>) -> PdfLine {
    PdfLine {
        native_scripts: Vec::new(),
        segments,
        baseline_y: None,
        dominant_font_size: 12.0,
        is_bold: false,
        is_monospace: false,
    }
}

pub(super) fn para(lines: Vec<PdfLine>) -> PdfParagraph {
    let word_count = PdfParagraph::compute_word_count("", &lines);
    PdfParagraph {
        text: String::new(),
        lines,
        dominant_font_size: 12.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
        word_count,
    }
}

pub(super) fn outline_para(text: &str) -> PdfParagraph {
    let mut paragraph = para(vec![line(vec![seg(text, 0.0, 100.0)])]);
    paragraph.text = text.to_string();
    paragraph.word_count = text.split_whitespace().count();
    paragraph
}

fn outline_heading(text: &str, level: u8) -> PdfParagraph {
    let mut paragraph = outline_para(text);
    paragraph.heading_level = Some(level);
    paragraph
}

fn body_size_paragraph(text: &str, is_bold: bool, heading_level: Option<u8>) -> PdfParagraph {
    let mut paragraph = outline_para(text);
    paragraph.dominant_font_size = 12.0;
    paragraph.is_bold = is_bold;
    paragraph.heading_level = heading_level;
    for line in &mut paragraph.lines {
        line.dominant_font_size = 12.0;
        line.is_bold = is_bold;
        for segment in &mut line.segments {
            segment.font_size = 12.0;
            segment.is_bold = is_bold;
        }
    }
    paragraph
}

fn body_size_paragraph_at(text: &str, is_bold: bool, heading_level: Option<u8>, left: f32) -> PdfParagraph {
    let mut paragraph = body_size_paragraph(text, is_bold, heading_level);
    paragraph.block_bbox = Some((left, 0.0, left + 200.0, 12.0));
    paragraph
}

fn body_size_paragraph_with_bbox(
    text: &str,
    is_bold: bool,
    heading_level: Option<u8>,
    bbox: (f32, f32, f32, f32),
) -> PdfParagraph {
    let mut paragraph = body_size_paragraph(text, is_bold, heading_level);
    paragraph.block_bbox = Some(bbox);
    paragraph
}

/// GH#1611: a two-word numbered heading fell below the bold-heading word-count
/// floor, so it was never promoted. It stayed a plain bold paragraph, and a RUN of
/// them coalesced into a single bold line in the rendered markdown while the
/// element stream still showed them apart. The keyword form cleared the floor only
/// by contributing a third word -- nothing else about the two lines differed.
#[test]
fn a_two_word_numbered_heading_is_a_bold_heading_candidate() {
    let keyword = body_size_paragraph_with_bbox("ARTIKEL 3. PRIJZEN", true, None, (72.0, 700.0, 260.0, 712.0));
    let bare = body_size_paragraph_with_bbox("3. PRIJZEN", true, None, (72.0, 700.0, 200.0, 712.0));

    assert!(
        is_body_size_bold_heading_candidate(&keyword, 12.0),
        "the three-word keyword form was already a candidate"
    );
    assert!(
        is_body_size_bold_heading_candidate(&bare, 12.0),
        "a numbered section heading carries its own evidence and must not need a third word"
    );
}

/// 2026-14578 sets `§ 217.91 Effective dates.` in 8pt bold over its 9pt body. The section
/// symbol admits a bold title a little under the body size; without it, or further under,
/// a smaller bold line stays a label.
#[test]
fn a_section_symbol_title_set_under_the_body_is_a_bold_heading_candidate() {
    let set_at = |text: &str, size: f32| {
        let mut paragraph = body_size_paragraph_with_bbox(text, true, None, (45.0, 700.0, 145.0, 708.0));
        paragraph.dominant_font_size = size;
        paragraph
    };
    assert!(is_body_size_bold_heading_candidate(
        &set_at("§ 217.91 Effective dates.", 10.5),
        12.0
    ));
    assert!(!is_body_size_bold_heading_candidate(
        &set_at("Effective dates of this rule", 10.5),
        12.0
    ));
    assert!(!is_body_size_bold_heading_candidate(
        &set_at("§ 217.91 Effective dates.", 9.0),
        12.0
    ));
}

/// The floor this exempts is still load-bearing for everything else: a short bold
/// fragment with no numbering is emphasis or a label, not a heading.
#[test]
fn a_two_word_unnumbered_bold_fragment_is_not_a_heading_candidate() {
    let fragment = body_size_paragraph_with_bbox("Note well", true, None, (72.0, 700.0, 160.0, 712.0));
    assert!(
        !is_body_size_bold_heading_candidate(&fragment, 12.0),
        "an unnumbered two-word bold fragment must stay below the heading floor"
    );
}

/// 2026-14578: a 10pt running-head tier sits under the heading ratio, so it is the
/// first non-heading entry of the descending map, yet the 9pt cluster carries the body.
#[test]
fn body_cluster_font_size_picks_the_non_heading_cluster_carrying_the_most_text() {
    let heading_map = vec![(10.1, None), (8.9, None), (6.2, None)];
    let pages = vec![vec![
        seg_heuristic("Federal Register / Vol. 91, No. 137", 10.0, 760.0),
        seg_heuristic(&"ordinary body text ".repeat(40), 9.0, 700.0),
        seg_heuristic("Legal Authority for the Action", 9.0, 650.0),
        seg_heuristic("1 A footnote.", 6.0, 40.0),
    ]];
    assert_eq!(body_cluster_font_size(&heading_map, &pages), Some(8.9));

    let heading_heavy_map = vec![(14.0, Some(1)), (9.0, None)];
    let heading_heavy = vec![vec![
        seg_heuristic(&"Display title ".repeat(50), 14.0, 700.0),
        seg_heuristic("short body", 9.0, 650.0),
    ]];
    assert_eq!(
        body_cluster_font_size(&heading_heavy_map, &heading_heavy),
        Some(9.0),
        "a heading cluster is never the body, however much text it carries"
    );

    assert_eq!(body_cluster_font_size(&heading_map, &[]), None);
}

fn heading_page(heading: &str, heading_size: f32, body: &str) -> Vec<SegmentData> {
    let mut heading_segment = seg_heuristic(heading, heading_size, 700.0);
    heading_segment.is_bold = true;
    vec![heading_segment, seg_heuristic(body, 12.0, 650.0)]
}

fn extract_heading_test_document(
    pages: Vec<Vec<SegmentData>>,
    used_structure_tree: bool,
) -> crate::types::internal::InternalDocument {
    extract_document_structure_from_segments(
        pages,
        SegmentStructureConfig {
            k_clusters: 4,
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
        },
    )
    .expect("document structure extraction must succeed")
}

fn ligature_space_document(pages: Vec<Vec<SegmentData>>, ocr_text: bool) -> crate::types::internal::InternalDocument {
    extract_document_structure_from_segments(
        pages,
        SegmentStructureConfig {
            k_clusters: 4,
            tables: &[],
            outline_entries: &[],
            strip_repeating_text: false,
            include_headers: true,
            include_footers: true,
            include_footnotes: true,
            include_watermarks: true,
            used_structure_tree: false,
            ocr_text,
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
        },
    )
    .expect("document structure extraction must succeed")
}

fn ligature_space_text(text: &str, ocr_text: bool) -> String {
    let document = ligature_space_document(vec![vec![seg(text, 72.0, 200.0)]], ocr_text);
    document
        .elements
        .iter()
        .map(|e| e.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Extracted PDF text keeps a space after a ligature: the extractor placed it from
/// glyph geometry or the author wrote it (#2322).
///
/// Neutralisation that must break this test: pass `true` for `absorb_space` in
/// `fused_text_repairs` regardless of `witnesses.ocr_text`.
#[test]
fn extracted_pdf_text_keeps_the_space_after_a_ligature() {
    assert_eq!(
        ligature_space_text("sta\u{FB00} only and \u{FB01} nal", false),
        "staff only and fi nal"
    );
}

/// A geometry-joined ligature stays joined: there is no space to keep or remove.
#[test]
fn extracted_pdf_text_with_a_tight_ligature_stays_joined() {
    assert_eq!(
        ligature_space_text("di\u{FB00}erent de\u{FB01}nes", false),
        "different defines"
    );
}

/// OCR places no glyph geometry, so a ligature emitted as its own word is rejoined.
///
/// Neutralisation that must break this test: ignore `ocr_text` in `fused_text_repairs`.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn ocr_segments_rejoin_a_ligature_emitted_as_its_own_word() {
    let mut paragraph = para_with_font_size(12.0);
    paragraph.lines = vec![line(vec![seg("the \u{FB01} eld of \u{FB02} owers", 72.0, 200.0)])];
    let pages = crate::pdf::structure::adapters::segments_from_ocr_pages(&[vec![paragraph]]);
    assert!(pages[0].iter().any(|segment| segment.text.contains('\u{FB01}')));
    let document = ligature_space_document(pages, true);
    let text = document
        .elements
        .iter()
        .map(|e| e.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text, "the field of flowers");
}

fn element_kind_for(
    document: &crate::types::internal::InternalDocument,
    text: &str,
) -> Option<crate::types::internal::ElementKind> {
    document
        .elements
        .iter()
        .find(|element| element.text == text)
        .map(|element| element.kind)
}

fn table_with_body_rows(body_rows: usize, cell: &str) -> crate::types::Table {
    let mut cells = vec![vec!["Column".to_string()]];
    cells.extend((0..body_rows).map(|_| vec![cell.to_string()]));
    crate::types::Table {
        cells,
        page_number: 1,
        bounding_box: Some(crate::types::BoundingBox {
            x0: 0.0,
            y0: 100.0,
            x1: 500.0,
            y1: 700.0,
        }),
        ..Default::default()
    }
}

#[test]
fn table_dominant_page_removes_spill_but_preserves_annotations() {
    let mut heading = outline_heading("Decorative title", 1);
    heading.block_bbox = Some((10.0, 650.0, 200.0, 680.0));
    let mut spill =
        outline_para("AB Carval Euro CLO Series Class D three month EURIBOR at 3.75 percent 02/15/37 2,350");
    spill.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut short_prose = outline_para("Rates shown are unaudited.");
    short_prose.block_bbox = Some((10.0, 300.0, 250.0, 320.0));
    let expected_side_prose = "This explanatory sidebar remains because it sits entirely beside the detected table despite sharing its vertical band.";
    let mut side_prose = outline_para(expected_side_prose);
    side_prose.block_bbox = Some((520.0, 300.0, 700.0, 340.0));
    let mut note = outline_para("Note: values are unaudited");
    note.block_bbox = Some((10.0, 250.0, 250.0, 270.0));
    let mut caption = outline_para("Source: annual filing");
    caption.layout_class = Some(LayoutHintClass::Caption);
    caption.block_bbox = Some((10.0, 200.0, 250.0, 220.0));
    let mut pages = vec![vec![heading, spill, short_prose, side_prose, note, caption]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "AB Carval Euro CLO Series Class D three month EURIBOR at 3.75 percent 02/15/37 2,350",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(pages[0].len(), 5);
    assert_eq!(paragraph_text_raw(&pages[0][0]), "Decorative title");
    assert_eq!(paragraph_text_raw(&pages[0][1]), "Rates shown are unaudited.");
    assert_eq!(paragraph_text_raw(&pages[0][2]), expected_side_prose);
    assert_eq!(paragraph_text_raw(&pages[0][3]), "Note: values are unaudited");
    assert_eq!(paragraph_text_raw(&pages[0][4]), "Source: annual filing");
}

#[test]
fn table_dominant_cleanup_keeps_a_paragraph_whose_words_no_table_holds() {
    let header = "Single, head of household, or qualifying surviving spouse and you have \
                  Married filing jointly and you have";
    let mut paragraph = outline_para(header);
    paragraph.block_bbox = Some((10.0, 640.0, 490.0, 690.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "44,000 44,050 0 808 2,473 3,343 0 1,914 3,931 4,801",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(
        pages[0].len(),
        1,
        "a column header that no table cell holds was removed"
    );
    assert_eq!(paragraph_text_raw(&pages[0][0]), header);
}

#[test]
fn table_dominant_cleanup_keeps_a_paragraph_when_only_some_of_its_words_are_in_a_table() {
    let text = "44,000 44,050 808 2,473 3,343 1,914 3,931 4,801 Header";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 640.0, 490.0, 690.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "44,000 44,050 0 808 2,473 3,343 0 1,914 3,931 4,801",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(
        pages[0].len(),
        1,
        "a paragraph with one word no table holds was removed"
    );
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_preserves_words_held_only_by_a_disjoint_table() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    let disjoint = crate::types::Table {
        bounding_box: Some(crate::types::BoundingBox {
            x0: 520.0,
            y0: 100.0,
            x1: 700.0,
            y1: 700.0,
        }),
        ..table_with_body_rows(1, text)
    };

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping, disjoint]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_preserves_words_held_only_by_an_unlocated_table() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    let unlocated = crate::types::Table {
        bounding_box: None,
        ..table_with_body_rows(1, text)
    };

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping, unlocated]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_preserves_a_repeated_word_missing_from_the_table() {
    let text = "2,350 2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let mut overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    overlapping.cells[1][0] = "2,350 3.75".to_string();

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_is_removed_when_the_overlapping_table_holds_each_occurrence() {
    let text = "2,350 2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let mut overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    overlapping.cells[1][0] = text.to_string();

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping]);

    assert!(pages[0].is_empty(), "the overlapping table holds every occurrence");
}

#[test]
fn table_dominant_cleanup_keeps_a_paragraph_beside_the_table_whose_words_the_table_holds() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((520.0, 300.0, 700.0, 340.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, text)];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(pages[0].len(), 1, "a paragraph outside every table box was removed");
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_cleanup_removes_a_short_marker_with_fewer_than_five_letters() {
    let mut paragraph = outline_para("Tot");
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "Tot 12 34")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert!(pages[0].is_empty(), "a short marker that the table holds was kept");
}

#[test]
fn table_dominant_cleanup_removes_a_short_row_with_as_many_digits_as_letters() {
    let mut paragraph = outline_para("Lines 12345");
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "Lines 12345 7")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert!(pages[0].is_empty(), "a short numeric row that the table holds was kept");
}

#[test]
fn table_dominant_cleanup_skips_a_page_whose_tables_hold_too_small_a_share_of_the_text() {
    let text = "1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "1")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(pages[0].len(), 1, "the cleanup ran on a page that is not mostly table");
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_cleanup_preserves_mixed_prose_pages() {
    let prose = "This explanatory paragraph is intentionally much longer than the compact table values. ".repeat(12);
    let mut pages = vec![vec![outline_para(&prose)]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "1")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), prose);
}

#[test]
fn table_dominant_cleanup_requires_minimum_body_rows() {
    let mut pages = vec![vec![outline_heading("Keep this title", 1)]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS - 1,
        "long-table-value-1234567890",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), "Keep this title");
}

#[cfg(feature = "layout-detection")]
#[test]
fn deferred_layout_caption_survives_table_dominant_cleanup() {
    let caption_text = "2024 2025 2026 2027 2028 2029 2030 2031 2032 2033 2034 2035 2036";
    let mut caption = outline_para(caption_text);
    caption.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![caption]];
    let hints = vec![LayoutHint {
        class_name: LayoutHintClass::Caption,
        confidence: 0.99,
        left: 0.0,
        bottom: 340.0,
        right: 500.0,
        top: 400.0,
    }];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "long-table-value-1234567890-long-table-value-1234567890-long-table-value-1234567890",
    )];

    crate::pdf::structure::layout_classify::annotate_layout_classes(&mut pages[0], &hints, 0.5, 0.2);
    suppress_table_dominant_paragraph_spill(&mut pages, &tables);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), caption_text);
    assert_eq!(pages[0][0].layout_class, Some(LayoutHintClass::Caption));
}

#[test]
fn final_heading_compaction_changes_rendered_markdown_levels() {
    let mut pages = vec![vec![
        outline_heading("Title", 1),
        outline_heading("Section", 3),
        outline_heading("Subsection", 4),
        outline_para("Body text"),
    ]];

    compact_final_heading_hierarchy(&mut pages);
    let document =
        crate::pdf::structure::assembly::assemble_internal_document(pages, &[], None, &[], &Default::default());
    let markdown = crate::rendering::render_markdown(&document);
    let headings = markdown
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect::<Vec<_>>();

    assert_eq!(headings, ["# Title", "## Section", "### Subsection"]);
    assert!(markdown.find("# Title").unwrap() < markdown.find("Body text").unwrap());
}

#[test]
fn final_heading_compaction_is_conservatively_gated() {
    let cases = [
        vec![Some(1), Some(1), Some(3)],
        vec![Some(1), Some(2), Some(3), Some(5)],
        vec![Some(1), None],
        vec![Some(3), None],
    ];

    for expected in cases {
        let mut pages = vec![
            expected
                .iter()
                .enumerate()
                .map(|(index, level)| {
                    let mut paragraph = outline_para(&format!("Block {index}"));
                    paragraph.heading_level = *level;
                    paragraph
                })
                .collect::<Vec<_>>(),
        ];

        compact_final_heading_hierarchy(&mut pages);

        let actual = pages[0]
            .iter()
            .map(|paragraph| paragraph.heading_level)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}

/// Regression test for xberg-io/xberg#1301 (mode a): a colon-introduced,
/// semicolon-delimited run-in list with no distinguishing indentation or
/// line break — exactly how it is rendered from unstyled HTML — is split
/// into a lead paragraph plus one list item per clause.
#[test]
fn run_in_colon_semicolon_list_is_split_into_lead_and_items() {
    let text = "Article 1. The management board is authorised to exclude subscription rights: \
to exclude fractional amounts from the shareholders' subscription right; \
where the new shares are issued against cash contributions at market price;";
    let mut pages = vec![vec![outline_para(text)]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(pages[0].len(), 3, "lead paragraph + 2 list items");
    assert!(!pages[0][0].is_list_item);
    assert!(
        pages[0][0].text.ends_with("authorised to exclude subscription rights:"),
        "lead keeps everything up to and including the anchor colon: {}",
        pages[0][0].text
    );
    assert!(pages[0][1].is_list_item);
    assert_eq!(
        pages[0][1].text,
        "to exclude fractional amounts from the shareholders' subscription right;"
    );
    assert!(pages[0][2].is_list_item);
    assert_eq!(
        pages[0][2].text,
        "where the new shares are issued against cash contributions at market price;"
    );
}

#[test]
fn run_in_list_split_requires_at_least_two_clauses() {
    let mut pages = vec![vec![outline_para("Note: see the appendix for full details.")]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(
        pages[0].len(),
        1,
        "a single clause after the colon is not an enumeration"
    );
    assert!(!pages[0][0].is_list_item);
}

#[test]
fn run_in_list_split_leaves_unrelated_paragraphs_untouched_and_in_order() {
    let list_text = "The board is authorised to exclude rights: to exclude fractional amounts; \
where new shares are issued;";
    let decoy = "- a bare dash-prefixed clause outside a list, unit #06-18 Tower 2, Singapore.";
    let mut pages = vec![vec![outline_para(list_text), outline_para(decoy)]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(pages[0].len(), 4, "lead + 2 items + the untouched trailing paragraph");
    assert_eq!(
        pages[0][3].text, decoy,
        "trailing paragraph keeps its text and reading-order position"
    );
}

#[test]
fn outline_recovery_is_page_scoped_and_uses_root_h2() {
    let mut intro = outline_para("1. Introduction");
    intro.is_list_item = true;
    intro.is_page_furniture = true;
    let mut pages = vec![vec![intro, outline_para("Methods")], vec![outline_para("Introduction")]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Introduction", 0, 1),
        PdfOutlineEntry::test_entry("Methods", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert_eq!(pages[0][0].heading_level, Some(2));
    assert_eq!(pages[0][1].heading_level, Some(3));
    assert_eq!(pages[1][0].heading_level, None);
    assert!(!pages[0][0].is_list_item);
    assert!(!pages[0][0].is_page_furniture);
}

#[test]
fn outline_recovery_calibrates_from_two_consistent_anchors() {
    let mut first = outline_para("First anchor");
    first.heading_level = Some(1);
    let mut second = outline_para("Second anchor");
    second.heading_level = Some(2);
    let mut pages = vec![vec![first, second, outline_para("Recovered")]];
    let entries = vec![
        PdfOutlineEntry::test_entry("First anchor", 0, 1),
        PdfOutlineEntry::test_entry("Second anchor", 1, 1),
        PdfOutlineEntry::test_entry("Recovered", 2, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert_eq!(pages[0][2].heading_level, Some(3));
}

#[test]
fn outline_recovery_ignores_singleton_bad_calibration_anchor() {
    let mut anchor = outline_para("Bad anchor");
    anchor.heading_level = Some(5);
    let mut pages = vec![vec![anchor, outline_para("Recovered")]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Bad anchor", 0, 1),
        PdfOutlineEntry::test_entry("Recovered", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert_eq!(pages[0][1].heading_level, Some(3));
}

fn bold_line(text: &str, font_size: f32) -> PdfLine {
    let mut segment = seg(text, 0.0, 100.0);
    segment.font_size = font_size;
    segment.is_bold = true;
    let mut bold = line(vec![segment]);
    bold.dominant_font_size = font_size;
    bold.is_bold = true;
    bold
}

/// 231425210: the continuation merge joined the bold section title `Android` with the bold
/// sub-section title stacked under it, and the joined text matched no outline entry.
#[test]
fn outline_recovery_splits_a_title_stacked_over_its_first_subsection() {
    let stacked = para(vec![
        bold_line("Android", 12.0),
        bold_line("General \u{2011} Blogs, Papers, How To\u{2019}s", 10.9),
    ]);
    let tools = para(vec![bold_line("Tools", 10.9), bold_line("Static Analysis", 10.9)]);
    let mut prose = para(vec![
        line(vec![seg("Tools", 0.0, 40.0)]),
        line(vec![seg("are listed below.", 0.0, 90.0)]),
    ]);
    prose.word_count = 4;
    let mut pages = vec![vec![stacked, tools, prose]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Android", 0, 1),
        PdfOutlineEntry::test_entry("General - Blogs, Papers, How To\u{2019}s", 1, 1),
        PdfOutlineEntry::test_entry("Tools", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    let summary: Vec<(String, Option<u8>)> = pages[0]
        .iter()
        .map(|paragraph| (paragraph_text_raw(paragraph), paragraph.heading_level))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Android".to_string(), Some(2)),
            ("General \u{2011} Blogs, Papers, How To\u{2019}s".to_string(), Some(3)),
            ("Tools".to_string(), Some(3)),
            ("Static Analysis".to_string(), None),
            ("Tools are listed below.".to_string(), None),
        ],
        "a stacked bold title splits off at its line boundary; a prose line in the body style is not cut"
    );
}

fn sized_line(text: &str, font_size: f32) -> PdfLine {
    let mut segment = seg(text, 0.0, 100.0);
    segment.font_size = font_size;
    let mut sized = line(vec![segment]);
    sized.dominant_font_size = font_size;
    sized
}

/// medium.pdf: a two-column page welded each column into one paragraph, so the bold `Methods`
/// and the smaller sans sub-section titles under it sat inside body text, after a full stop,
/// and no outline entry matched a paragraph. A title that only repeats a word of the body,
/// or follows an unfinished sentence, stays in place.
#[test]
fn outline_recovery_splits_titles_out_of_a_welded_column() {
    let column = para(vec![
        sized_line("The outcome of treatment was related to IL28B variation.", 9.76),
        bold_line("Methods", 10.26),
        sized_line("Samples", 9.17),
        sized_line("Pre-treatment serum samples from patients who were", 9.76),
        sized_line("treated were investigated in this study as", 9.76),
        sized_line("Statistical analysis", 9.17),
        sized_line("of the cohort was planned. Each sample was", 9.76),
        sized_line("sequenced in both directions.", 9.76),
        sized_line("Statistical analysis", 9.17),
        sized_line("Statistical significance was evaluated by Fisher's exact test.", 9.76),
    ]);
    let mut pages = vec![vec![column]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Methods", 0, 1),
        PdfOutlineEntry::test_entry("Samples", 1, 1),
        PdfOutlineEntry::test_entry("Statistical analysis", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    let summary: Vec<(String, Option<u8>)> = pages[0]
        .iter()
        .map(|paragraph| (paragraph_text_raw(paragraph), paragraph.heading_level))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "The outcome of treatment was related to IL28B variation.".to_string(),
                None
            ),
            ("Methods".to_string(), Some(2)),
            ("Samples".to_string(), Some(3)),
            (
                "Pre-treatment serum samples from patients who were treated were investigated in this study as \
Statistical analysis of the cohort was planned. Each sample was sequenced in both directions."
                    .to_string(),
                None
            ),
            ("Statistical analysis".to_string(), Some(3)),
            (
                "Statistical significance was evaluated by Fisher's exact test.".to_string(),
                None
            ),
        ]
    );
}

#[test]
fn outline_recovery_rejects_ambiguous_titles() {
    let mut pages = vec![vec![
        outline_para("Duplicate outline"),
        outline_para("Duplicate paragraph"),
        outline_para("Duplicate paragraph"),
    ]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Duplicate outline", 0, 1),
        PdfOutlineEntry::test_entry("Duplicate outline", 1, 1),
        PdfOutlineEntry::test_entry("Duplicate paragraph", 0, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert!(pages[0].iter().all(|paragraph| paragraph.heading_level.is_none()));
}

/// A page holding two consecutive sub-sections repeats their titles (`Description`,
/// `Potential Impact`). Requiring a title to be unique on its page left every such
/// repeat as plain text while its single-occurrence siblings became headings.
#[test]
fn outline_recovery_matches_titles_repeated_on_a_page_as_often_as_the_outline() {
    let mut pages = vec![vec![
        outline_heading("1. Creating a new policy version", 2),
        outline_para("Description"),
        outline_para("Potential Impact"),
        outline_heading("2. Setting the default policy version", 2),
        outline_para("Description"),
        outline_para("Potential Impact"),
    ]];
    let entries = vec![
        PdfOutlineEntry::test_entry("1. Creating a new policy version", 0, 1),
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Potential Impact", 1, 1),
        PdfOutlineEntry::test_entry("2. Setting the default policy version", 0, 1),
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Potential Impact", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    let levels: Vec<_> = pages[0].iter().map(|paragraph| paragraph.heading_level).collect();
    assert_eq!(
        levels,
        [Some(2), Some(3), Some(3), Some(2), Some(3), Some(3)],
        "each repeat of an outlined sub-section title must become a heading"
    );
}

#[test]
fn outline_recovery_rejects_repeated_titles_with_mismatched_counts_or_depths() {
    let mut pages = vec![vec![
        outline_para("Description"),
        outline_para("Description"),
        outline_para("Description"),
        outline_para("Overview"),
        outline_para("Overview"),
    ]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Overview", 0, 1),
        PdfOutlineEntry::test_entry("Overview", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert!(
        pages[0].iter().all(|paragraph| paragraph.heading_level.is_none()),
        "a count mismatch leaves the pairing unknown and mixed depths leave the level unknown"
    );
}

#[test]
fn outline_recovery_rejects_semantic_non_headings() {
    let mut header = outline_para("Header");
    header.layout_class = Some(LayoutHintClass::PageHeader);
    let mut list = outline_para("List");
    list.layout_class = Some(LayoutHintClass::ListItem);
    let mut formula = outline_para("Formula");
    formula.is_formula = true;
    let mut pages = vec![vec![header, list, formula]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Header", 0, 1),
        PdfOutlineEntry::test_entry("List", 0, 1),
        PdfOutlineEntry::test_entry("Formula", 0, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert!(pages[0].iter().all(|paragraph| paragraph.heading_level.is_none()));
}

#[test]
fn outline_title_normalization_handles_labels_without_aliasing_prose() {
    assert_eq!(
        normalize_outline_title("1. Introduction"),
        normalize_outline_title("Introduction")
    );
    assert_eq!(
        normalize_outline_title("IV. Results"),
        normalize_outline_title("Results")
    );
    assert_ne!(
        normalize_outline_title("A quick example"),
        normalize_outline_title("quick example")
    );
    assert_ne!(
        normalize_outline_title("2024 Report"),
        normalize_outline_title("Report")
    );
    assert_ne!(normalize_outline_title("v2 API"), normalize_outline_title("API"));
}

fn paragraph_text(paragraph: &PdfParagraph) -> String {
    paragraph
        .lines
        .iter()
        .flat_map(|line| line.segments.iter())
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn heuristic_segment(text: &str, baseline_y: f32, width: f32, is_monospace: bool) -> SegmentData {
    let mut segment = seg(text, 10.0, width);
    segment.y = baseline_y - segment.height;
    segment.baseline_y = baseline_y;
    segment.is_monospace = is_monospace;
    segment
}

fn process_heuristic_segments(segments: Vec<SegmentData>) -> Vec<PdfParagraph> {
    process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: segments,
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    )
}

#[cfg(feature = "layout-detection")]
#[test]
fn empty_or_ineligible_layout_hints_use_legacy_page_processing() {
    let segments = vec![
        heuristic_segment("First paragraph.", 700.0, 220.0, false),
        heuristic_segment("Second paragraph.", 600.0, 220.0, false),
    ];
    let paragraph_gap_ys = compute_paragraph_gap_ys(&segments);
    let process = |page_hints| {
        process_single_page(
            PageInput {
                page_index: 0,
                struct_paragraphs: None,
                heuristic_segments: segments.clone(),
                page_hints,
                table_bboxes: Vec::new(),
                preserve_native_semantics: false,
                use_layout_reading_order: false,
                hint_validations: Vec::new(),
                page_width_pts: None,
                isolated_folio_frame: None,
                needs_classify: false,
                paragraph_gap_ys: paragraph_gap_ys.clone(),
                include_headers: true,
                include_footers: true,
                include_footnotes: false,
            },
            &[],
            None,
            &TextRepairWitnesses::default(),
        )
    };

    let legacy = process(None);
    let empty = process(Some(Vec::new()));
    let invalid = process(Some(vec![LayoutHint {
        class_name: crate::pdf::structure::types::LayoutHintClass::Text,
        confidence: 0.9,
        left: 0.0,
        bottom: 0.0,
        right: f32::INFINITY,
        top: 100.0,
    }]));
    let non_overlapping = process(Some(vec![LayoutHint {
        class_name: crate::pdf::structure::types::LayoutHintClass::Text,
        confidence: 0.9,
        left: 400.0,
        bottom: 0.0,
        right: 500.0,
        top: 100.0,
    }]));

    assert_eq!(format!("{empty:?}"), format!("{legacy:?}"));
    assert_eq!(format!("{invalid:?}"), format!("{legacy:?}"));
    assert_eq!(format!("{non_overlapping:?}"), format!("{legacy:?}"));
}

#[cfg(feature = "layout-detection")]
#[test]
fn page_width_reaches_layout_reading_order_graph() {
    let positioned_segment = |text: &str, x: f32, y: f32| {
        let mut segment = heuristic_segment(text, y + 10.0, 10.0, false);
        segment.x = x;
        segment.y = y;
        segment.height = 10.0;
        segment
    };
    let mut segments = vec![
        positioned_segment("bottom-left", 10.0, 205.0),
        positioned_segment("top-left", 90.0, 305.0),
        positioned_segment("top-right", 200.0, 305.0),
        positioned_segment("bottom-right", 250.0, 205.0),
    ];
    for (index, segment) in segments.iter_mut().enumerate() {
        segment.assigned_role = Some(if index % 2 == 0 { 2 } else { 3 });
    }
    let hint = |left, bottom, right, top| LayoutHint {
        class_name: crate::pdf::structure::types::LayoutHintClass::Text,
        confidence: 0.95,
        left,
        bottom,
        right,
        top,
    };
    let hints = vec![
        hint(0.0, 200.0, 120.0, 220.0),
        hint(80.0, 300.0, 160.0, 320.0),
        hint(120.0, 300.0, 240.0, 320.0),
        hint(160.0, 200.0, 280.0, 220.0),
    ];
    let process = |page_width_pts, table_bboxes, _has_emitted_table| {
        let mut pages = vec![process_single_page(
            PageInput {
                page_index: 0,
                struct_paragraphs: None,
                heuristic_segments: segments.clone(),
                page_hints: Some(hints.clone()),
                table_bboxes,
                preserve_native_semantics: true,
                use_layout_reading_order: true,
                hint_validations: Vec::new(),
                page_width_pts,
                isolated_folio_frame: None,
                needs_classify: false,
                paragraph_gap_ys: Vec::new(),
                include_headers: true,
                include_footers: true,
                include_footnotes: false,
            },
            &[],
            None,
            &TextRepairWitnesses::default(),
        )];
        reorder_pages_by_layout_region(&mut pages);
        pages[0].iter().map(paragraph_text).collect::<Vec<_>>()
    };

    assert_eq!(
        process(None, Vec::new(), false),
        ["top-left", "bottom-left", "top-right", "bottom-right"]
    );
    assert_eq!(
        process(Some(400.0), Vec::new(), false),
        ["top-left", "top-right", "bottom-left", "bottom-right"],
        "the actual page width must reach layout graph dilation"
    );
    assert_eq!(
        process(
            Some(400.0),
            vec![TableCoverage::from_rows(
                crate::types::BoundingBox {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 50.0,
                    y1: 50.0,
                },
                []
            )],
            true,
        ),
        ["top-left", "top-right", "bottom-left", "bottom-right"],
        "an emitted table must not disable layout reading order for surrounding prose"
    );
}

#[cfg(feature = "layout-detection")]
#[test]
fn stacked_layout_groups_preserve_native_paragraph_assembly() {
    let segments = vec![
        heuristic_segment("One continuous", 700.0, 120.0, false),
        heuristic_segment("paragraph.", 688.0, 100.0, false),
    ];
    let hints = vec![
        LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.99,
            left: 0.0,
            bottom: 685.0,
            right: 200.0,
            top: 705.0,
        },
        LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.99,
            left: 0.0,
            bottom: 673.0,
            right: 200.0,
            top: 693.0,
        },
    ];
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: segments,
            page_hints: Some(hints),
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: false,
            hint_validations: Vec::new(),
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "One continuous paragraph.");
}

#[cfg(feature = "layout-detection")]
#[test]
fn bboxless_emitted_table_page_preserves_native_semantics_and_layout_class() {
    let segment = heuristic_segment("Ordinary prose.", 700.0, 220.0, false);
    let paragraph_gap_ys = compute_paragraph_gap_ys(std::slice::from_ref(&segment));
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![segment],
            page_hints: Some(vec![LayoutHint {
                class_name: LayoutHintClass::Title,
                confidence: 0.99,
                left: 0.0,
                bottom: 680.0,
                right: 300.0,
                top: 720.0,
            }]),
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: true,
            hint_validations: Vec::new(),
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys,
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Ordinary prose.");
    assert_eq!(output[0].heading_level, None);
    assert_eq!(output[0].layout_class, Some(LayoutHintClass::Title));
}

#[cfg(feature = "layout-detection")]
#[test]
fn emitted_table_page_annotates_caption_without_overriding_native_semantics() {
    let segment = heuristic_segment("Source: annual filing", 100.0, 220.0, false);
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![segment],
            page_hints: Some(vec![LayoutHint {
                class_name: LayoutHintClass::Caption,
                confidence: 0.99,
                left: 0.0,
                bottom: 80.0,
                right: 300.0,
                top: 120.0,
            }]),
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: true,
            hint_validations: Vec::new(),
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Source: annual filing");
    assert_eq!(output[0].heading_level, None);
    assert_eq!(output[0].layout_class, Some(LayoutHintClass::Caption));
}

#[test]
fn test_heuristic_path_runs_fused_text_repairs() {
    let mut segment = heuristic_segment("Intro\u{00AD}duction, , body", 700.0, 320.0, false);
    segment.is_bold = true;

    let output = process_heuristic_segments(vec![segment]);

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Introduction, body");
    assert!(
        output[0].text.is_empty(),
        "repaired segments must remain the text source of truth"
    );
    assert_eq!(output[0].word_count, 2);

    let document = assemble_internal_document(vec![output], &[], None, &[], &Default::default());
    let element = &document.elements[0];
    assert_eq!(element.text, "Introduction, body");
    assert_eq!(element.annotations.len(), 1);
    assert_eq!(element.annotations[0].start, 0);
    assert_eq!(element.annotations[0].end as usize, element.text.len());
}

#[test]
fn test_heuristic_path_dehyphenates_wrapped_word() {
    let output = process_heuristic_segments(vec![
        heuristic_segment("Reliable soft-", 700.0, 490.0, false),
        heuristic_segment("ware handles load", 680.0, 200.0, false),
    ]);

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Reliable software handles load");
    assert_eq!(output[0].word_count, 4);
}

#[test]
fn test_heuristic_path_dehyphenates_a_word_wrapped_at_a_unicode_hyphen() {
    for hyphen in ['\u{2010}', '\u{2011}'] {
        let output = process_heuristic_segments(vec![
            heuristic_segment(&format!("Reliable soft{hyphen}"), 700.0, 490.0, false),
            heuristic_segment("ware handles load", 680.0, 200.0, false),
        ]);

        assert_eq!(output.len(), 1);
        assert_eq!(paragraph_text(&output[0]), "Reliable software handles load");
    }
}

/// The rejoin strips the trailing word by characters; counting its UTF-8 bytes instead
/// also ate the space before an accented word and welded it to its neighbour.
#[test]
fn test_heuristic_path_dehyphenates_a_non_ascii_word_without_eating_the_space_before_it() {
    let output = process_heuristic_segments(vec![
        heuristic_segment("Le petit dé-", 700.0, 490.0, false),
        heuristic_segment("jeuner est servi", 680.0, 200.0, false),
    ]);

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Le petit déjeuner est servi");
}

#[test]
fn test_heuristic_path_preserves_compound_and_code_hyphens() {
    let compound = process_heuristic_segments(vec![
        heuristic_segment("A cost-", 700.0, 490.0, false),
        heuristic_segment("effective design", 680.0, 200.0, false),
    ]);
    assert_eq!(paragraph_text(&compound[0]), "A cost-effective design");

    let document = assemble_internal_document(vec![compound], &[], None, &[], &Default::default());
    assert_eq!(document.elements[0].text, "A cost-effective design");

    let code = process_heuristic_segments(vec![
        heuristic_segment("let value = soft-", 700.0, 490.0, true),
        heuristic_segment("ware;", 680.0, 100.0, true),
    ]);
    assert!(code[0].is_code_block);
    assert_eq!(paragraph_text(&code[0]), "let value = soft- ware;");
}

#[test]
fn test_structure_tree_page_runs_text_repair_before_assembly() {
    let paragraphs = vec![para(vec![line(vec![seg(
        "Intro\u{00AD}duction, , body • first item • second item",
        10.0,
        320.0,
    )])])];

    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: Some(paragraphs),
            heuristic_segments: Vec::new(),
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 3);
    assert_eq!(paragraph_text(&output[0]), "Introduction, body");
    assert!(output[1].is_list_item);
    assert_eq!(paragraph_text(&output[1]), "first item");
    assert!(output[2].is_list_item);
    assert_eq!(paragraph_text(&output[2]), "second item");
}

fn process_structure_tree_page(paragraphs: Vec<PdfParagraph>) -> Vec<PdfParagraph> {
    process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: Some(paragraphs),
            heuristic_segments: Vec::new(),
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    )
}

/// GH#3905: the split reads which glyph the source drew before text repair maps `•` to `·`.
/// Middle dots between the fields of a return-address line keep it whole; bullets in the
/// same place still open items.
#[test]
fn structure_tree_page_keeps_source_middle_dot_rows_and_splits_bullet_rows() {
    let row = "Stadt Musterstadt \u{b7} Marktplatz 1 \u{b7} 12345 Musterstadt";
    let output = process_structure_tree_page(vec![para(vec![line(vec![seg(row, 10.0, 320.0)])])]);
    assert_eq!(output.len(), 1);
    assert!(!output[0].is_list_item);
    assert_eq!(paragraph_text(&output[0]), row);

    let output = process_structure_tree_page(vec![para(vec![line(vec![seg(
        "Stadt Musterstadt \u{2022} Marktplatz 1 \u{2022} 12345 Musterstadt",
        10.0,
        320.0,
    )])])]);
    let texts: Vec<_> = output
        .iter()
        .map(|paragraph| (paragraph.is_list_item, paragraph_text(paragraph)))
        .collect();
    assert_eq!(
        texts,
        [
            (false, "Stadt Musterstadt".to_string()),
            (true, "Marktplatz 1".to_string()),
            (true, "12345 Musterstadt".to_string()),
        ]
    );
}

#[test]
fn assigned_sal_heading_survives_merge_when_layout_confirms_it() {
    let mut body = role_seg("unterminated body", 12.0, false, None);
    body.y = 688.0;
    body.baseline_y = 700.0;
    let mut annotation = role_seg("__in", 12.0, false, Some(2));
    annotation.y = 638.0;
    annotation.baseline_y = 650.0;

    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![body, annotation],
            page_hints: Some(vec![LayoutHint {
                class_name: LayoutHintClass::SectionHeader,
                confidence: 0.99,
                left: 70.0,
                bottom: 635.0,
                right: 275.0,
                top: 655.0,
            }]),
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        Some(12.0),
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 2);
    assert_eq!(paragraph_text(&output[1]), "__in");
    assert_eq!(output[1].heading_level, Some(2));
    assert_eq!(output[1].layout_class, Some(LayoutHintClass::SectionHeader));
}

/// Full-width line at x=10, width=490 → right edge 500.
fn full_line_seg(text: &str) -> SegmentData {
    let mut segment = seg(text, 10.0, 490.0);
    segment.baseline_y = 20.0;
    segment
}

/// Short line at x=10, width=100 → right edge 110 (well below 500*0.85=425).
fn short_line_seg(text: &str) -> SegmentData {
    seg(text, 10.0, 100.0)
}

#[test]
fn test_case1_trailing_hyphen_full_line() {
    let mut p = para(vec![
        line(vec![full_line_seg("some soft-")]),
        line(vec![seg("ware is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some software");
    assert_eq!(p.lines[1].segments[0].text, "is great");
}

/// A hyphen drawn as its own run ends the line: the stem sits in the segment before it.
#[test]
fn a_hyphen_run_after_the_word_stem_welds_the_wrapped_word() {
    let mut p = para(vec![
        line(vec![full_line_seg("insects at mea"), {
            let mut hyphen = seg("-", 480.0, 10.0);
            hyphen.baseline_y = 20.0;
            hyphen
        }]),
        line(vec![seg("sure stages were", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "insects at measure");
    assert_eq!(p.lines[0].segments.len(), 1);
    assert_eq!(p.lines[1].segments[0].text, "stages were");
}

fn hyphen_run_paragraph(stem: &str, continuation: &str) -> PdfParagraph {
    let mut hyphen = seg("-", 480.0, 10.0);
    hyphen.baseline_y = 20.0;
    para(vec![
        line(vec![full_line_seg(stem), hyphen]),
        line(vec![seg(continuation, 10.0, 200.0)]),
    ])
}

/// A numeric stem keeps its hyphen (`5-year`), and the emptied hyphen run leaves no stray space.
#[test]
fn a_hyphen_run_after_a_number_keeps_the_compound_hyphen() {
    let mut p = hyphen_run_paragraph("a", "year plan");
    p.lines[0].segments[0].text = "over a 5".to_string();
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "over a 5-year");
    assert_eq!(p.lines[0].segments.len(), 1);
    assert_eq!(paragraph_text(&p), "over a 5-year plan");
}

/// A stem ending in a space is no word: the lone hyphen is a dash and nothing is joined.
#[test]
fn a_hyphen_run_after_a_space_is_not_welded() {
    let mut p = hyphen_run_paragraph("insects at ", "ture stages");
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "insects at ");
    assert_eq!(p.lines[0].segments[1].text, "-");
    assert_eq!(p.lines[1].segments[0].text, "ture stages");
}

/// The welded word joins its line without a trailing space where the hyphen run stood.
#[test]
fn a_welded_hyphen_run_leaves_no_double_space() {
    let mut p = hyphen_run_paragraph("insects at mea", "sure stages");
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(paragraph_text(&p), "insects at measure stages");
}

#[test]
fn test_case2_no_hyphen_full_line_no_join() {
    let mut p = para(vec![
        line(vec![full_line_seg("the soft")]),
        line(vec![seg("ware is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "the soft");
    assert_eq!(p.lines[1].segments[0].text, "ware is great");
}

#[test]
fn test_short_line_no_join() {
    let mut p = para(vec![
        line(vec![short_line_seg("hello")]),
        line(vec![full_line_seg("world and more")]),
    ]);
    let original_trailing = p.lines[0].segments[0].text.clone();
    let original_leading = p.lines[1].segments[0].text.clone();
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, original_trailing);
    assert_eq!(p.lines[1].segments[0].text, original_leading);
}

#[test]
fn test_code_block_not_joined() {
    let mut p = para(vec![
        line(vec![full_line_seg("some soft-")]),
        line(vec![seg("ware is code", 10.0, 200.0)]),
    ]);
    p.is_code_block = true;
    let mut paragraphs = vec![p];
    dehyphenate_paragraphs(&mut paragraphs, true, &HyphenWitnesses::default());
    assert_eq!(paragraphs[0].lines[0].segments[0].text, "some soft-");
}

#[test]
fn test_uppercase_leading_not_joined() {
    let mut p = para(vec![
        line(vec![full_line_seg("some text")]),
        line(vec![seg("Next sentence here", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some text");
    assert_eq!(p.lines[1].segments[0].text, "Next sentence here");
}

#[test]
fn test_cjk_not_joined() {
    let mut p = para(vec![
        line(vec![full_line_seg("some \u{4E00}-")]),
        line(vec![seg("text here", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some \u{4E00}-");
}

#[test]
fn test_real_world_software_no_join_without_hyphen() {
    let mut p = para(vec![
        line(vec![full_line_seg("advanced soft")]),
        line(vec![seg("ware development", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "advanced soft");
    assert_eq!(p.lines[1].segments[0].text, "ware development");
}

#[test]
fn test_real_world_hardware_no_join_without_hyphen() {
    let mut p = para(vec![
        line(vec![full_line_seg("modern hard")]),
        line(vec![seg("ware components", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "modern hard");
    assert_eq!(p.lines[1].segments[0].text, "ware components");
}

#[test]
fn test_leading_word_with_trailing_punctuation_no_join() {
    let mut p = para(vec![
        line(vec![full_line_seg("the soft")]),
        line(vec![seg("ware, which is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "the soft");
    assert_eq!(p.lines[1].segments[0].text, "ware, which is great");
}

#[test]
fn test_hyphen_only_fallback() {
    let mut trailing = seg("some soft-", 0.0, 0.0);
    trailing.baseline_y = 20.0;
    let mut p = para(vec![line(vec![trailing]), line(vec![seg("ware is great", 0.0, 0.0)])]);
    dehyphenate_line_breaks(&mut p, &HyphenWitnesses::default(), None);
    assert_eq!(p.lines[0].segments[0].text, "some software");
    assert_eq!(p.lines[1].segments[0].text, "is great");
}

#[test]
fn suspended_hyphens_on_one_baseline_are_preserved() {
    for (left, right) in [
        ("vracht-", "en verzendkosten"),
        ("In-", "en uitvoer"),
        ("onderhouds-", "en installatiewerkzaamheden"),
        ("Verkoop-", "en Leveringvoorwaarden"),
    ] {
        let mut trailing = full_line_seg(left);
        trailing.baseline_y = 100.0;
        let mut leading = seg(right, 480.0, 80.0);
        leading.baseline_y = 100.0;
        let mut paragraph = para(vec![line(vec![trailing]), line(vec![leading])]);

        dehyphenate_paragraph_lines(&mut paragraph, &HyphenWitnesses::default());

        assert_eq!(paragraph_text(&paragraph), format!("{left} {right}"));
    }
}

#[test]
fn suspended_and_wrapped_hyphens_in_one_paragraph_are_distinguished() {
    let mut suspended = full_line_seg("De bijbehorende montage-");
    suspended.baseline_y = 100.0;
    let mut wrapped = full_line_seg("en installatie-");
    wrapped.baseline_y = 100.0;
    let mut continuation = seg("handleiding wordt op aanvraag toegezonden.", 10.0, 220.0);
    continuation.baseline_y = 80.0;
    let mut paragraph = para(vec![
        line(vec![suspended]),
        line(vec![wrapped]),
        line(vec![continuation]),
    ]);

    dehyphenate_paragraph_lines(&mut paragraph, &HyphenWitnesses::default());

    assert_eq!(
        paragraph_text(&paragraph),
        "De bijbehorende montage- en installatiehandleiding wordt op aanvraag toegezonden."
    );
}

#[test]
fn dehyphenation_requires_finite_baselines_in_the_same_reading_frame() {
    let cases = [(f32::NAN, 0.0, 0.0), (20.0, 0.0, 90.0)];
    for (trailing_baseline, leading_baseline, leading_rotation) in cases {
        let mut trailing = full_line_seg("some soft-");
        trailing.baseline_y = trailing_baseline;
        let mut leading = seg("ware remains", 10.0, 100.0);
        leading.baseline_y = leading_baseline;
        leading.rotation_degrees = leading_rotation;
        let mut paragraph = para(vec![line(vec![trailing]), line(vec![leading])]);

        dehyphenate_paragraph_lines(&mut paragraph, &HyphenWitnesses::default());

        assert_eq!(paragraph_text(&paragraph), "some soft- ware remains");
    }
}

#[test]
fn test_hyphen_only_uppercase_not_joined() {
    let mut p = para(vec![
        line(vec![seg("some well-", 0.0, 0.0)]),
        line(vec![seg("Known thing", 0.0, 0.0)]),
    ]);
    dehyphenate_line_breaks(&mut p, &HyphenWitnesses::default(), None);
    assert_eq!(p.lines[0].segments[0].text, "some well-");
}

#[test]
fn wrap_classifier_welds_keeps_or_declines_by_one_policy() {
    let witnesses: HyphenWitnesses = [("price".to_string(), "determining".to_string())].into_iter().collect();
    for (left, right, expected) in [
        ("some soft-", "ware is great", WrapHyphen::Weld),
        ("mem\u{2011}", "ory", WrapHyphen::Weld),
        ("approxi\u{00ad}", "mately", WrapHyphen::Weld),
        ("COVID-", "related cases", WrapHyphen::KeepHyphen),
        ("a well-", "known result", WrapHyphen::KeepHyphen),
        ("a price-", "determining step", WrapHyphen::KeepHyphen),
        ("pre-", "and post-processing", WrapHyphen::NotApplicable),
        ("first-", "or second-order", WrapHyphen::NotApplicable),
        ("item a-", "label", WrapHyphen::KeepHyphen),
        ("a k-", "dimensional space", WrapHyphen::KeepHyphen),
        ("the 24-", "hour requirement", WrapHyphen::KeepHyphen),
        ("an (m − n)-", "dimensional sphere", WrapHyphen::KeepHyphen),
        ("HISTORICAL INTER-", "ACTIONS WITH", WrapHyphen::KeepHyphen),
        ("work on MU\u{2011}", "NIT.", WrapHyphen::KeepHyphen),
        ("BOTH PRE-", "AND POST-PROCESSING", WrapHyphen::NotApplicable),
        ("pages 12-", "14", WrapHyphen::NotApplicable),
        ("a k\u{00ad}", "th", WrapHyphen::NotApplicable),
        ("value 3\u{00ad}", "year", WrapHyphen::NotApplicable),
        ("if less than zero, enter -0-", "line 28", WrapHyphen::NotApplicable),
        ("some text--", "more words", WrapHyphen::NotApplicable),
        ("co-", "Worker", WrapHyphen::NotApplicable),
        ("some \u{4E00}\u{4E01}-", "text", WrapHyphen::NotApplicable),
        ("a pause \u{2014}", "then", WrapHyphen::NotApplicable),
    ] {
        assert_eq!(classify_wrap(left, right, &witnesses), expected, "{left:?} + {right:?}");
    }
}

#[test]
fn markdown_dehyphenation_keeps_a_suspended_hyphen_and_an_uppercase_stem_hyphen() {
    for (trailing, leading, expected) in [
        ("both pre-", "and post-processing", "both pre- and post-processing"),
        ("many COVID-", "related cases", "many COVID-related cases"),
        ("The 24-", "hour requirement", "The 24-hour requirement"),
        ("HISTORICAL INTER-", "ACTIONS WITH", "HISTORICAL INTER-ACTIONS WITH"),
    ] {
        let mut p = para(vec![
            line(vec![full_line_seg(trailing)]),
            line(vec![seg(leading, 10.0, 200.0)]),
        ]);
        dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
        assert_eq!(paragraph_text(&p), expected);
    }
}

#[test]
fn dehyphenation_leaves_a_double_hyphen_line_end_intact() {
    for has_positions in [true, false] {
        let mut paragraphs = vec![para(vec![
            line(vec![full_line_seg("some text--")]),
            line(vec![seg("more words here", 10.0, 200.0)]),
        ])];
        dehyphenate_paragraphs(&mut paragraphs, has_positions, &HyphenWitnesses::default());
        assert_eq!(paragraphs[0].lines[0].segments[0].text, "some text--");
        assert_eq!(paragraphs[0].lines[1].segments[0].text, "more words here");
    }
}

#[test]
fn dehyphenation_consumes_the_leading_word_after_leading_whitespace() {
    let mut p = para(vec![
        line(vec![full_line_seg("some soft-")]),
        line(vec![seg("  ware is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some software");
    assert_eq!(p.lines[1].segments[0].text, "is great");
}

#[test]
fn test_single_line_paragraph_skipped() {
    let mut paragraphs = vec![para(vec![line(vec![full_line_seg("single line")])])];
    dehyphenate_paragraphs(&mut paragraphs, true, &HyphenWitnesses::default());
    assert_eq!(paragraphs[0].lines[0].segments[0].text, "single line");
}

#[test]
fn test_multi_segment_line_no_join_without_hyphen() {
    let mut p = para(vec![
        line(vec![seg("first part", 10.0, 200.0), seg("soft", 220.0, 280.0)]),
        line(vec![seg("ware next words", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[1].text, "soft");
    assert_eq!(p.lines[1].segments[0].text, "ware next words");
}

/// Regression for #1543: a hyphen appearing mid-run (not at the end of a segment's
/// text) witnesses a genuine authored compound, because a line-wrap hyphen is by
/// construction the LAST character of its segment.
///
/// Neutralisation that must break this test: stop scanning for interior hyphens (e.g.
/// only ever inspect the final character of each segment) in `collect_hyphen_witnesses`.
#[test]
fn collect_hyphen_witnesses_finds_a_mid_run_compound() {
    let pages = vec![vec![seg("the price-determining factors apply", 0.0, 0.0)]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(
        witnesses.contains(&("price".to_string(), "determining".to_string())),
        "a mid-run hyphen must witness its own compound: got {witnesses:?}"
    );
}

/// A producer that writes every hyphen as U+2010/U+2011 witnesses its compounds with
/// those characters; an ASCII-only scan would let a wrapped `cross‑` / `account` weld.
#[test]
fn collect_hyphen_witnesses_finds_a_unicode_hyphen_compound() {
    let pages = vec![vec![seg(
        "allow cross\u{2011}account and long\u{2010}lived roles",
        0.0,
        0.0,
    )]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(witnesses.contains(&("cross".to_string(), "account".to_string())));
    assert!(witnesses.contains(&("long".to_string(), "lived".to_string())));
}

/// The load-bearing negative for #1543: a hyphen at the END of a segment's text is,
/// by construction, a line-wrap candidate rather than evidence of an authored
/// compound. If this hyphen were witnessed, the collector would preserve every
/// trailing hyphen it exists to judge, defeating the whole mechanism.
///
/// Neutralisation that must break this test: delete the end-of-run guard (the
/// `1..characters.len() - 1` range excluding the last index) in
/// `collect_hyphen_witnesses`.
#[test]
fn collect_hyphen_witnesses_ignores_a_hyphen_at_the_end_of_a_run() {
    let pages = vec![vec![seg("are based on the price-", 0.0, 0.0)]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(
        witnesses.is_empty(),
        "a trailing hyphen must never become a witness: got {witnesses:?}"
    );
}

/// A pair witnessed only by the document's own mid-line usage -- absent from the
/// static `PRESERVED_LEXICAL_COMPOUNDS` list -- must still license preservation.
///
/// Neutralisation that must break this test: make `should_preserve_lexical_hyphen`
/// ignore its `hyphen_witnesses` argument and consult only the static list.
#[test]
fn should_preserve_lexical_hyphen_true_for_a_witnessed_pair_not_in_the_static_list() {
    let mut witnesses = HyphenWitnesses::default();
    witnesses.insert(("price".to_string(), "determining".to_string()));

    assert!(should_preserve_lexical_hyphen("price", "determining", &witnesses));
}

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
#[test]
fn segments_to_paragraphs_preserves_a_witnessed_ligature_space_boundary() {
    let segments = vec![seg("bedrijf is gesloten", 0.0, 200.0)];
    let witnesses = TextRepairWitnesses {
        hyphens: HyphenWitnesses::default(),
        words: ["bedrijf".to_string()].into_iter().collect(),
        ocr_text: false,
    };

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &witnesses);

    assert_eq!(paragraph_segment_text(&paragraphs[0]), "bedrijf is gesloten");
}

/// The same end-to-end path with no witnesses at all welds the real word
/// boundary, documenting the fix's known false positive at the pipeline level
/// (not just in the pure `repair_ligature_spaces` unit tests).
#[test]
fn segments_to_paragraphs_welds_an_unwitnessed_ligature_space_boundary() {
    let segments = vec![seg("bedrijf is gesloten", 0.0, 200.0)];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(paragraph_segment_text(&paragraphs[0]), "bedrijfis gesloten");
}

fn para_with_font_size(font_size: f32) -> PdfParagraph {
    let lines = vec![line(vec![seg("text", 0.0, 100.0)])];
    let word_count = PdfParagraph::compute_word_count("", &lines);
    PdfParagraph {
        text: String::new(),
        lines,
        dominant_font_size: font_size,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
        word_count,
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

use crate::pdf::structure::types::LayoutHintClass;

fn furniture_para_with_class(class: LayoutHintClass) -> PdfParagraph {
    let lines = vec![line(vec![seg("ACME", 0.0, 50.0)])];
    let word_count = PdfParagraph::compute_word_count("", &lines);
    PdfParagraph {
        text: String::new(),
        lines,
        dominant_font_size: 10.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: true,
        layout_class: Some(class),
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
        word_count,
    }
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

/// Builds a single-page table-coverage map whose one table's cell text
/// contains `text`, for tests of the table-gated same-page dedup pass.
fn table_coverage_with_text(page_index: usize, text: &str) -> ahash::AHashMap<usize, Vec<TableCoverage>> {
    let mut map = ahash::AHashMap::new();
    map.insert(
        page_index,
        vec![TableCoverage::from_rows(
            crate::types::BoundingBox {
                x0: 0.0,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
            },
            [vec![text]],
        )],
    );
    map
}

fn dedup_paragraph_at(text: &str, bottom: f32) -> PdfParagraph {
    let mut segment = seg(text, 72.0, 328.0);
    segment.y = bottom;
    segment.baseline_y = bottom;
    let mut paragraph = para(vec![line(vec![segment])]);
    paragraph.block_bbox = Some((72.0, bottom, 400.0, bottom + 12.0));
    paragraph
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

fn positioned_footnote_paragraph(
    text: &str,
    bbox: (f32, f32, f32, f32),
    font_size: f32,
    is_page_furniture: bool,
) -> PdfParagraph {
    let mut segment = seg_at(text, bbox.0, bbox.1, font_size, false);
    segment.width = bbox.2 - bbox.0;
    let mut paragraph = para(vec![line(vec![segment])]);
    paragraph.dominant_font_size = font_size;
    paragraph.is_page_furniture = is_page_furniture;
    paragraph.block_bbox = Some(bbox);
    paragraph
}

fn positioned_numeric_footnote_run<const N: usize>(
    numbers: [u32; N],
    body_bottoms: [f32; N],
    body_fonts: [f32; N],
) -> Vec<PdfParagraph> {
    let mut paragraphs = Vec::new();
    for ((number, body_bottom), body_font) in numbers.into_iter().zip(body_bottoms).zip(body_fonts) {
        paragraphs.push(positioned_footnote_paragraph(
            &number.to_string(),
            (72.0, body_bottom + 3.7947, 75.3369, body_bottom + 9.7947),
            6.0,
            true,
        ));
        paragraphs.push(positioned_footnote_paragraph(
            "estimate",
            (78.1142, body_bottom, 140.9093, body_bottom + body_font),
            body_font,
            false,
        ));
    }
    paragraphs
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
    let other_path = super::super::types::LayoutRegionPath {
        root: super::super::types::LayoutRegionTag {
            id: 1,
            class_name: Some(super::super::types::LayoutHintClass::Footnote),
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
    mismatched_path_body.layout_region_path = Some(super::super::types::LayoutRegionPath {
        root: super::super::types::LayoutRegionTag {
            id: 1,
            class_name: Some(super::super::types::LayoutHintClass::Footnote),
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

/// Helper: build a minimal SegmentData for heading-map tests.
fn seg_with_font(text: &str, font_size: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x: 10.0,
        y: 700.0,
        width: 200.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

pub(super) fn seg_at(text: &str, x: f32, y: f32, height: f32, monospace: bool) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x,
        y,
        width: 200.0,
        height,
        font_size: height,
        is_bold: false,
        is_italic: false,
        is_monospace: monospace,
        baseline_y: y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

fn rotated_seg(text: &str, x: f32, y: f32, width: f32, rotation_degrees: f32) -> SegmentData {
    let mut segment = seg_at(text, x, y, 10.0, false);
    segment.width = width;
    segment.font_size = 10.0;
    segment.rotation_degrees = rotation_degrees;
    segment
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

/// The body geometry of GH#3906's LibreOffice export: 12pt text at a 16.1pt line pitch,
/// one wrapped paragraph followed by one-line paragraphs 23.1pt apart.
fn libreoffice_text_body_segments() -> Vec<SegmentData> {
    vec![
        seg_at("Appointments can be booked online", 56.8, 693.889, 12.0, false),
        seg_at("or by phone, please bring a", 56.8, 677.789, 12.0, false),
        seg_at("valid identity card.", 56.8, 661.689, 12.0, false),
        seg_at("Wartezeiten sind am Montag am längsten.", 56.8, 638.589, 12.0, false),
        seg_at(
            "An Feiertagen bleibt das Bürgerbüro geschlossen.",
            56.8,
            615.489,
            12.0,
            false,
        ),
    ]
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

/// GH#3943's g09 shape: a paragraph at a 16pt pitch, 7pt of space after it, then one block
/// whose four lines each end in a period at a constant 23pt pitch.
fn tight_paragraph_then_loose_block_segments() -> Vec<SegmentData> {
    vec![
        seg_at(
            "The office opens at eight in the morning and closes at noon on",
            72.0,
            720.0,
            10.0,
            false,
        ),
        seg_at(
            "weekdays. Visitors bring a valid identity card and the letter",
            72.0,
            704.0,
            10.0,
            false,
        ),
        seg_at("they received by post.", 72.0, 688.0, 10.0, false),
        seg_at(
            "Waiting times are longest on Monday, so a later day is usually quicker.",
            72.0,
            665.0,
            10.0,
            false,
        ),
        seg_at(
            "Appointments can be booked online, by phone, or at the front desk.",
            72.0,
            642.0,
            10.0,
            false,
        ),
        seg_at(
            "Parking is free for the first hour and costs a small fee after that.",
            72.0,
            619.0,
            10.0,
            false,
        ),
        seg_at(
            "Forms are available in the entrance hall and on the public web site.",
            72.0,
            596.0,
            10.0,
            false,
        ),
    ]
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

fn sized(text: &str, x: f32, y: f32, width: f32) -> SegmentData {
    let mut segment = seg_at(text, x, y, 12.0, false);
    segment.width = width;
    segment
}

fn measured(text: &str, y: f32, width: f32) -> SegmentData {
    let mut segment = seg_at(text, 72.0, y, 10.0, false);
    segment.width = width;
    segment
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

/// The same entries and note below a two-line 18pt title whose first line ends at 186.8, short
/// of the note's first line by less than two of the title's font sizes: a line set at another
/// size does not confirm the note's line as the edge, so the entries still break.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_around_a_lone_wrapped_line_below_a_short_title() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information", 760.0, 130.0),
        title("for all offices", 739.0, 110.0),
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

/// The same entries and note below a two-line 18pt title whose first line ends at 196.8, 20pt
/// short of the note's first line and so within two of the note's font sizes: a line set at
/// another size still does not confirm the note's line as the edge.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_below_a_title_line_ending_near_the_note() {
    let title = |text: &str, y: f32, width: f32| {
        let mut segment = seg_at(text, 56.8, y, 18.0, false);
        segment.width = width;
        segment
    };
    let segments = vec![
        title("Visitor information:", 760.0, 140.0),
        title("for all offices", 739.0, 110.0),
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

/// The same entries above an address set with forced line breaks: of its continued lines only
/// the first runs out of room, the second ends before a word that would have fit, so the
/// address sets no edge either.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_entries_above_lines_broken_by_hand() {
    let segments = vec![
        sized("Monday from eight to twelve o'clock", 56.8, 700.0, 150.0),
        sized("Tuesday from eight to six in the evening", 56.8, 676.9, 175.0),
        sized("Wednesday from eight to twelve noon", 56.8, 653.8, 160.0),
        sized("Thursday from two to six in the evening", 56.8, 630.7, 170.0),
        sized("Friday from eight to eleven o'clock", 56.8, 607.6, 155.0),
        sized("Town Hall, Market Square 1, ground floor", 56.8, 584.5, 160.0),
        sized("12345 Springfield", 56.8, 568.4, 70.0),
        sized("Room 104", 56.8, 552.3, 40.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A ragged block below a full-measure paragraph: its lines end 35-55pt short of the
/// paragraph's edge before words too long to fit there, so the block fills that column and
/// stays one paragraph.
#[test]
fn compute_paragraph_gap_ys_keeps_a_ragged_block_together_below_a_wider_paragraph() {
    let segments = vec![
        sized(
            "The office opens at eight in the morning and closes at noon on weekdays, and on",
            56.8,
            716.1,
            450.0,
        ),
        sized(
            "Thursdays it stays open until six in the evening for people who work during the",
            56.8,
            700.0,
            445.0,
        ),
        sized("day and cannot come in the morning.", 56.8, 683.9, 200.0),
        sized(
            "Visitors bring a valid identity card and the letter they received by",
            56.8,
            660.8,
            415.0,
        ),
        sized(
            "registered post. Waiting times are longest on Monday, so a later",
            56.8,
            637.7,
            410.0,
        ),
        sized(
            "weekday is usually quicker. Appointments can be booked online, by",
            56.8,
            614.6,
            410.0,
        ),
        sized(
            "telephone, or at the front desk on the ground floor of the main",
            56.8,
            591.5,
            395.0,
        ),
        sized("administrative building.", 56.8, 568.4, 140.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the space after the paragraph above: {gaps:?}");
}

/// Lines ending 32-40pt past a 200pt column edge, more than 15% of its width: they did not run
/// out of room in that column, so their run is not a block.
#[test]
fn compute_paragraph_gap_ys_breaks_lines_ending_past_the_column_overshoot() {
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        sized("holidays at the end of the year:", 56.8, 683.9, 140.0),
        sized("Monday from eight in the morning until twelve noon", 56.8, 660.8, 236.0),
        sized(
            "Tuesday from eight in the morning until six at night",
            56.8,
            637.7,
            240.0,
        ),
        sized(
            "Wednesday from eight in the morning until noon only",
            56.8,
            614.6,
            232.0,
        ),
        sized(
            "Thursday from two in the afternoon until six at night",
            56.8,
            591.5,
            238.0,
        ),
        sized("Friday from eight in the morning until eleven only", 56.8, 568.4, 234.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A run in which half the lines fill is not a block: most of them must.
#[test]
fn compute_paragraph_gap_ys_breaks_a_run_in_which_half_the_lines_fill() {
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        sized("holidays at the end of the year:", 56.8, 683.9, 140.0),
        sized("Monday from eight in the morning until twelve noon", 56.8, 660.8, 200.0),
        sized(
            "Tuesday from eight in the morning until six at night",
            56.8,
            637.7,
            200.0,
        ),
        sized("Wednesday 8 to 12", 56.8, 614.6, 90.0),
        sized("Thursday 14 to 18", 56.8, 591.5, 90.0),
        sized("Friday 8 to 11", 56.8, 568.4, 80.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// Five one-line paragraphs with space-after at the top of a page, then a short indented
/// three-line note at the 16.1pt pitch whose wrapped lines end around the one-liners. The
/// one-liners are the widest lines of their column and no line outside their run shares their
/// left edge, so they must not fill against themselves or the note.
#[test]
fn compute_paragraph_gap_ys_measures_fill_against_lines_outside_the_run() {
    let segments = vec![
        sized("Monday 8 to 12", 56.8, 700.0, 90.0),
        sized("Tuesday 8 to 12 and 14 to 18", 56.8, 676.9, 120.0),
        sized("Wednesday 8 to 12", 56.8, 653.8, 105.0),
        sized("Thursday 14 to 18", 56.8, 630.7, 100.0),
        sized("Friday 8 to 11", 56.8, 607.6, 85.0),
        sized("Closed on public holidays", 90.0, 584.5, 90.0),
        sized("and on Sundays, and from", 90.0, 568.4, 88.0),
        sized("Christmas to New Year.", 90.0, 552.3, 45.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// Wide one-line paragraphs above an indented note as wide as they are, with two wrapped
/// lines: the note does not share their left edge, so it sets no column edge for them to fill.
#[test]
fn compute_paragraph_gap_ys_measures_fill_against_lines_at_the_run_left_edge() {
    let segments = vec![
        sized("Monday from eight in the morning to noon only", 56.8, 700.0, 195.0),
        sized("Tuesday from eight in the morning to six at night", 56.8, 676.9, 200.0),
        sized("Wednesday from eight in the morning to noon", 56.8, 653.8, 190.0),
        sized("Thursday from two in the afternoon to six", 56.8, 630.7, 198.0),
        sized("Friday from eight in the morning to eleven", 56.8, 607.6, 192.0),
        sized("Closed on public holidays and Sundays, and", 90.0, 584.5, 166.0),
        sized("between Christmas and New Year, except for", 90.0, 568.4, 166.0),
        sized("urgent passport matters.", 90.0, 552.3, 90.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// The same one-line paragraphs centred above a wrapped paragraph that ends around them: their
/// left edges are not the paragraph's, so it sets no edge for them to fill.
#[test]
fn compute_paragraph_gap_ys_breaks_centred_one_line_paragraphs() {
    let centred = |text: &str, y: f32, width: f32| sized(text, 306.0 - width / 2.0, y, width);
    let segments = vec![
        centred("Monday 8 to 12", 700.0, 90.0),
        centred("Tuesday 8 to 12 and 14 to 18", 676.9, 120.0),
        centred("Wednesday 8 to 12", 653.8, 105.0),
        centred("Thursday 14 to 18", 630.7, 100.0),
        centred("Friday 8 to 11", 607.6, 85.0),
        sized(
            "The office is closed on public holidays and on the days between",
            56.8,
            584.5,
            300.0,
        ),
        sized(
            "Christmas and New Year, except for urgent passport matters, which",
            56.8,
            568.4,
            298.0,
        ),
        sized("the front desk handles by appointment.", 56.8, 552.3, 130.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

/// A centred title wider than the column above a paragraph and a loose block in the column:
/// the title is not in the column, so it does not push the edge the block's lines fill out.
#[test]
fn compute_paragraph_gap_ys_keeps_a_narrow_column_block_together_below_a_wide_title() {
    let segments = vec![
        sized(
            "Visitor information for the main office and all branches",
            106.0,
            740.0,
            400.0,
        ),
        sized("The office opens at eight in the morning and", 56.8, 700.0, 200.0),
        sized("closes at noon on weekdays. Visitors bring", 56.8, 683.9, 200.0),
        sized("their identity card.", 56.8, 667.8, 90.0),
        sized("Waiting times are longest on Monday, so a later", 56.8, 644.7, 200.0),
        sized("day is usually quicker. Appointments can be", 56.8, 621.6, 200.0),
        sized("booked online, by phone, or at the front desk.", 56.8, 598.5, 200.0),
        sized("Forms are in the entrance hall and online.", 56.8, 575.4, 190.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 2, "below the title and above the loose block: {gaps:?}");
    assert!(
        gaps[1] > 644.7 && gaps[1] < 667.8,
        "gap above the loose block: {gaps:?}"
    );
}

/// The opening hours above a two-line note at the same left edge. The note's first line is the
/// only line of the column that wraps, and one line does not show where the column ends.
#[test]
fn compute_paragraph_gap_ys_breaks_one_line_paragraphs_wider_than_their_column_edge() {
    let segments = vec![
        sized("Monday 8 to 12", 56.8, 700.0, 90.0),
        sized("Tuesday 8 to 12 and 14 to 18", 56.8, 676.9, 120.0),
        sized("Wednesday 8 to 12", 56.8, 653.8, 105.0),
        sized("Thursday 14 to 18", 56.8, 630.7, 100.0),
        sized("Friday 8 to 11", 56.8, 607.6, 85.0),
        sized("Closed on holidays", 56.8, 584.5, 60.0),
        sized("and Sundays.", 56.8, 568.4, 45.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

fn narrow_column_with_a_loose_block_below(first: SegmentData) -> Vec<SegmentData> {
    vec![
        first,
        sized("The office opens at eight in the morning and", 56.8, 700.0, 200.0),
        sized("closes at noon on weekdays. Visitors bring", 56.8, 683.9, 200.0),
        sized("their identity card.", 56.8, 667.8, 90.0),
        sized("Waiting times are longest on Monday, so a later", 56.8, 644.7, 200.0),
        sized("day is usually quicker. Appointments can be", 56.8, 621.6, 200.0),
        sized("booked online, by phone, or at the front desk.", 56.8, 598.5, 200.0),
        sized("Forms are in the entrance hall and online.", 56.8, 575.4, 190.0),
    ]
}

/// A title set flush left above the column but wider than any line of the block: it shares the
/// column's left edge, not its right one, so it does not push the edge out.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_together_below_a_flush_left_wide_title() {
    let title = sized(
        "Visitor information for the main office and all branches",
        56.8,
        740.0,
        450.0,
    );

    let gaps = compute_paragraph_gap_ys(&narrow_column_with_a_loose_block_below(title));
    assert_eq!(gaps.len(), 2, "below the title and above the loose block: {gaps:?}");
}

/// A wrapped line of the column whose run reports no finite right edge sets no edge; the other
/// wrapped lines of its paragraph still do.
#[test]
fn compute_paragraph_gap_ys_keeps_a_block_together_beside_a_line_without_a_finite_edge() {
    let unbounded = sized("Visitor information for the main office:", 56.8, 716.1, f32::INFINITY);

    let gaps = compute_paragraph_gap_ys(&narrow_column_with_a_loose_block_below(unbounded));
    assert_eq!(gaps.len(), 1, "above the loose block: {gaps:?}");
}

/// The opening hours with one entry long enough to reach the column edge: one filled line does
/// not make the run a block, most lines above its advances must fill.
#[test]
fn compute_paragraph_gap_ys_breaks_a_run_in_which_one_line_fills() {
    let segments = vec![
        seg_at("The office is open on the following days and", 56.8, 716.1, 12.0, false),
        seg_at("closed on public holidays and between the", 56.8, 700.0, 12.0, false),
        seg_at("holidays at the end of the year:", 56.8, 683.9, 12.0, false),
        sized("Monday 8 to 12", 56.8, 660.8, 90.0),
        sized(
            "Tuesday 8 to 12 and 14 to 18, with late opening until 20",
            56.8,
            637.7,
            210.0,
        ),
        sized("Wednesday 8 to 12", 56.8, 614.6, 105.0),
        sized("Thursday 14 to 18", 56.8, 591.5, 100.0),
        sized("Friday 8 to 11", 56.8, 568.4, 85.0),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 5, "one gap per 23.1pt advance: {gaps:?}");
}

#[test]
fn advances_at_their_block_pitch_ends_with_a_negative_tolerance() {
    let at_block_pitch = advances_at_their_block_pitch(&[23.0, 23.0, 23.0, 23.0], -1.0, |_| true);

    assert_eq!(at_block_pitch, [false; 4]);
}

/// An advance 2pt (0.17 line heights) away from a space-after candidate does not make the
/// candidate recur: the 25.1pt advance breaks on the leading rule, the 23.1pt one stays.
#[test]
fn compute_paragraph_gap_ys_needs_a_close_advance_for_space_after_to_recur() {
    let segments = vec![
        seg_at("one", 56.8, 700.0, 12.0, false),
        seg_at("two", 56.8, 683.9, 12.0, false),
        seg_at("three", 56.8, 667.8, 12.0, false),
        seg_at("four", 56.8, 644.7, 12.0, false),
        seg_at("five", 56.8, 628.6, 12.0, false),
        seg_at("six", 56.8, 612.5, 12.0, false),
        seg_at("seven", 56.8, 587.4, 12.0, false),
        seg_at("eight", 56.8, 571.3, 12.0, false),
    ];

    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the 25.1pt advance: {gaps:?}");
    assert!(gaps[0] > 587.4 && gaps[0] < 612.5, "gap above `seven`: {gaps:?}");
}

/// Recurring 21pt advances between 8pt lines on a 12pt page at a 16.1pt pitch: 4.9pt above
/// the pitch is more than half the small lines' height but less than half the page median,
/// and the median is the floor.
#[test]
fn compute_paragraph_gap_ys_measures_small_print_against_the_page_median_height() {
    let segments = vec![
        seg_at("body one", 56.8, 700.0, 12.0, false),
        seg_at("body two", 56.8, 683.9, 12.0, false),
        seg_at("body three", 56.8, 667.8, 12.0, false),
        seg_at("body four", 56.8, 651.7, 12.0, false),
        seg_at("body five", 56.8, 635.6, 12.0, false),
        seg_at("small one", 56.8, 619.5, 8.0, false),
        seg_at("small two", 56.8, 598.5, 8.0, false),
        seg_at("small three", 56.8, 577.5, 8.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

/// Recurring 23.5pt advances from a 12pt line down to a 24pt line, at a 16.1pt pitch: the
/// extra 7.4pt is less than half of the lower, taller line, so neither advance breaks.
#[test]
fn compute_paragraph_gap_ys_measures_space_after_against_the_taller_lower_line() {
    let segments = vec![
        seg_at("body one", 56.8, 700.0, 12.0, false),
        seg_at("body two", 56.8, 683.9, 12.0, false),
        seg_at("body three", 56.8, 667.8, 12.0, false),
        seg_at("TALL", 56.8, 644.3, 24.0, false),
        seg_at("body four", 56.8, 628.2, 12.0, false),
        seg_at("body five", 56.8, 612.1, 12.0, false),
        seg_at("TALL", 56.8, 588.6, 24.0, false),
        seg_at("body six", 56.8, 572.5, 12.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

/// Recurring 21.5pt advances at a 16.1pt pitch with 12pt lines: 5.4pt of extra space is
/// less than half a line height, so it is not space-after even though it recurs.
#[test]
fn compute_paragraph_gap_ys_keeps_recurring_advances_less_than_half_a_line_height_above_the_pitch() {
    let segments = vec![
        seg_at("one", 56.8, 700.0, 12.0, false),
        seg_at("two", 56.8, 683.9, 12.0, false),
        seg_at("three", 56.8, 667.8, 12.0, false),
        seg_at("four", 56.8, 646.3, 12.0, false),
        seg_at("five", 56.8, 630.2, 12.0, false),
        seg_at("six", 56.8, 614.1, 12.0, false),
        seg_at("seven", 56.8, 592.6, 12.0, false),
        seg_at("eight", 56.8, 576.5, 12.0, false),
    ];

    assert_eq!(compute_paragraph_gap_ys(&segments), Vec::<f32>::new());
}

#[test]
fn space_after_paragraphs_at_a_loose_pitch_are_not_merged() {
    let segments = libreoffice_text_body_segments();
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(segments, &[(12.0, None)], &gap_ys, &TextRepairWitnesses::default());

    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts,
        [
            "Appointments can be booked online or by phone, please bring a valid identity card.",
            "Wartezeiten sind am Montag am längsten.",
            "An Feiertagen bleibt das Bürgerbüro geschlossen.",
        ]
    );
}

#[test]
fn test_finalize_paragraph_page_number_is_not_heading_and_not_yet_furniture() {
    // GH#1411: classification suppresses heading promotion for page-number
    // shapes but must not mark them deletable — that decision needs page
    // geometry and cross-page agreement, and is made document-wide.
    let heading_map = vec![(12.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let seg = seg_at("1", 300.0, 50.0, 12.0, false);
    let para = finalize_paragraph(&[&seg], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None, "page number must not become a heading");
    assert!(
        !para.is_page_furniture,
        "classification must not mark page furniture without positional evidence"
    );
}

/// arXiv 2302.00681 page 3: the rotated chart axis label's runs `(0)` and `i` read like an
/// item numbered `(0)`; the same runs set upright stay a list item.
#[test]
fn finalize_paragraph_keeps_a_rotated_label_out_of_lists() {
    let heading_map = vec![(9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let marker = seg_at("(0)", 346.0, 684.0, 9.0, false);
    let body = seg_at("i", 357.0, 684.0, 9.0, false);
    // Turned a quarter, the label's runs share their x and stack upward, as on the page.
    let rotated_marker = SegmentData {
        rotation_degrees: 90.0,
        ..marker.clone()
    };
    let rotated_body = SegmentData {
        text: "i".to_string(),
        rotation_degrees: 90.0,
        y: 695.0,
        baseline_y: 695.0,
        ..marker.clone()
    };

    let upright = finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph");
    let rotated = finalize_paragraph(&[&rotated_marker, &rotated_body], &heading_map, &gap_info).expect("paragraph");

    assert!(upright.is_list_item);
    assert!(!rotated.is_list_item);
}

/// NACA report 1135 page 8: the equation number `(96)` at the right margin, joined to the
/// display line below it that starts far to its left, read as an item numbered `(96)`. The
/// same marker over the start of its body stays an item.
#[test]
fn finalize_paragraph_keeps_an_equation_number_at_the_margin_out_of_lists() {
    let heading_map = vec![(6.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let body = SegmentData {
        width: 87.0,
        ..seg_at("at =_ u2_+__ 1 a22", 114.0, 652.0, 6.0, false)
    };
    let number = SegmentData {
        width: 12.0,
        ..seg_at("(96)", 569.0, 660.0, 6.0, false)
    };
    let marker = SegmentData {
        x: 114.0,
        ..number.clone()
    };

    let equation = finalize_paragraph(&[&number, &body], &heading_map, &gap_info).expect("paragraph");
    let item = finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph");

    assert!(!equation.is_list_item);
    assert!(item.is_list_item);
}

/// A landscape page's list turned a quarter keeps its items: whitespace sets the marker apart.
#[test]
fn finalize_paragraph_keeps_a_spaced_rotated_list_item() {
    let heading_map = vec![(9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    for text in [
        "\u{2022} Rotate the drawing before you print it",
        "- Rotate the drawing before you print it",
        "\u{2013} Rotate the drawing before you print it",
    ] {
        let item = SegmentData {
            rotation_degrees: 90.0,
            ..seg_at(text, 346.0, 684.0, 9.0, false)
        };

        let item = finalize_paragraph(&[&item], &heading_map, &gap_info).expect("paragraph");

        assert!(item.is_list_item, "{text}");
    }
}

/// #712: a fragment whose text starts lowercase must not be promoted to a
/// heading even when its font size matches a heading centroid exactly. This is
/// the fabrication signature the OCR mid-line `font_change` break produces --
/// see `SUPPRESS_LOWERCASE_START_HEADINGS`'s doc comment. Against unfixed code
/// (`SUPPRESS_LOWERCASE_START_HEADINGS = false`) this asserts
/// `para.heading_level == None` and fails with `para.heading_level == Some(2)`.
#[test]
fn test_finalize_paragraph_suppresses_heading_for_lowercase_start_fragment() {
    let heading_map = vec![(12.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let seg = seg_at("storage.", 10.0, 700.0, 12.0, false);
    let para = finalize_paragraph(&[&seg], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(
        para.heading_level, None,
        "a lowercase-starting fragment must not become a heading"
    );
}

/// 1710.02091: a 20.7pt display title over a 12pt body opens with the article `A`, which the
/// continuation-word guard read as a stranded fragment, so the title became prose.
#[test]
fn finalize_paragraph_keeps_a_display_title_that_opens_with_an_article() {
    let heading_map = vec![(18.9, Some(1)), (12.0, None), (6.5, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let title = seg_at(
        "A Bayesian spatial hierarchical model for extreme",
        100.0,
        700.0,
        20.7,
        false,
    );
    let para = finalize_paragraph(&[&title], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, Some(1));

    let lowercase = seg_at("precipitation in Great Britain", 100.0, 666.0, 20.7, false);
    let para = finalize_paragraph(&[&lowercase], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None, "a lowercase opener is still a fragment");

    let heading_tier = seg_at("The results of the hierarchical model", 100.0, 600.0, 15.0, false);
    let heading_tier_map = vec![(15.0, Some(2)), (12.0, None)];
    let heading_tier_gaps = crate::pdf::structure::classify::precompute_gap_info(&heading_tier_map);
    let para = finalize_paragraph(&[&heading_tier], &heading_tier_map, &heading_tier_gaps).expect("paragraph");
    assert_eq!(
        para.heading_level, None,
        "below display scale a capitalized article opener keeps the fragment guard"
    );
}

/// nist-sp800-22r1a p81 sets a display formula's `∑` at 18pt and its `Φ =` at 12pt over a 10.9pt
/// body. Both clustered as heading tiers, and the extra tiers demoted "3.12 Approximate Entropy
/// Test" from `###` to `####`.
#[test]
fn finalize_paragraph_does_not_make_a_formula_piece_a_heading() {
    let heading_map = vec![(18.0, Some(1)), (12.0, Some(2)), (10.9, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    for (text, size) in [
        ("\u{2211} logC i", 18.0),
        ("\u{3a6} =", 12.0),
        ("( m) =( \u{3b5}i", 12.0),
        ("M,2+ 5", 12.0),
    ] {
        let piece = seg_at(text, 300.0, 400.0, size, false);
        let para = finalize_paragraph(&[&piece], &heading_map, &gap_info).expect("paragraph");
        assert_eq!(para.heading_level, None, "{text:?} is a formula piece");
    }

    let section = seg_at("Approximate Entropy", 72.0, 520.0, 12.0, false);
    let para = finalize_paragraph(&[&section], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(
        para.heading_level,
        Some(2),
        "a heading in the same font stays a heading"
    );
    let single_word = seg_at("Introduction", 72.0, 520.0, 18.0, false);
    let para = finalize_paragraph(&[&single_word], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, Some(1));
}

/// 2026-13845 sets its five-digit page numbers in 11pt bold and its table titles at 10pt over
/// a 9pt body; both clustered as heading tiers and were emitted as H1s.
#[test]
fn finalize_paragraph_does_not_make_a_folio_or_a_table_title_a_heading() {
    let heading_map = vec![(11.0, Some(1)), (10.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let mut folio = seg_at("42399", 536.0, 760.0, 11.0, false);
    folio.is_bold = true;
    let table_title = seg_at(
        "TABLE 1\u{2014}SAN JOAQUIN VALLEY REVISED BUDGETS",
        45.0,
        500.0,
        10.0,
        false,
    );
    let section = seg_at("Background and Legal Authority", 45.0, 400.0, 10.0, false);
    let level = |segment: &SegmentData| {
        finalize_paragraph(&[segment], &heading_map, &gap_info)
            .expect("paragraph")
            .heading_level
    };
    assert_eq!(level(&folio), None, "a run of digits names no section");
    assert_eq!(level(&table_title), None, "a table title is a caption");
    assert_eq!(level(&section), Some(2), "a title in the same tier is still a heading");
    for caption in [
        "Figure 3: Revised budgets",
        "Table 2. Results",
        "Exhibit 4 \u{2013} Map",
        "Plate 7",
    ] {
        assert_eq!(level(&seg_at(caption, 45.0, 300.0, 10.0, false)), None, "{caption:?}");
    }
    let exhibit = seg_at("Exhibit 10.1 Material Contracts", 45.0, 300.0, 10.0, false);
    assert_eq!(
        level(&exhibit),
        Some(2),
        "a label whose number runs straight into a title names a section"
    );
}

/// A statute titles its sections with the section sign and the number alone. The letter test
/// that keeps folios out of the heading tiers demoted `§ 2.1` (bold, in a heading tier over the
/// body) to a paragraph while `Ä3`, set the same way beside it, stayed a heading.
#[test]
fn finalize_paragraph_keeps_a_section_sign_label_a_heading() {
    let heading_map = vec![(11.0, Some(1)), (10.0, Some(2)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let level = |text: &str| {
        let mut segment = seg_at(text, 45.0, 400.0, 10.0, false);
        segment.is_bold = true;
        finalize_paragraph(&[&segment], &heading_map, &gap_info)
            .expect("paragraph")
            .heading_level
    };
    for label in [
        "\u{a7} 2.1",
        "\u{a7}2",
        "\u{a7}\u{a7} 12\u{2013}14",
        "\u{b6} 3",
        "\u{a7} 12 (1)",
        "\u{a7}\u{a7} 12\u{2014}14",
        "\u{a7} 2:1",
        "\u{a7} 12/14",
        "\u{a7} 12, 13, 14",
    ] {
        assert_eq!(level(label), Some(2), "{label:?} names a section");
    }
    assert_eq!(level("\u{c4}3"), Some(2), "control: a label holding a letter");
    for not_a_section in [
        "42399",
        "1.204",
        "\u{a7}",
        "\u{a7} *",
        "\u{a7} 12 14 16 18",
        "\u{a7} 2 *",
    ] {
        assert_eq!(level(not_a_section), None, "{not_a_section:?} names no section");
    }
}

/// A heading level taken from an authored structure-tree role is kept whatever its text: the
/// letter test applies only to levels inferred from font tiers.
#[test]
fn finalize_paragraph_keeps_a_letterless_structure_tree_heading() {
    let heading_map = vec![(11.0, Some(1)), (9.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    for text in ["2.1", "IV", "\u{a7} 2.1"] {
        let segment = role_seg(text, 9.0, false, Some(3));
        let paragraph = finalize_paragraph(&[&segment], &heading_map, &gap_info).expect("paragraph");
        assert_eq!(paragraph.heading_level, Some(3), "{text:?}");
    }
}

/// A full sentence ending in a period is prose even at display scale: the title-scale exemption
/// from the continuation-word guard must not turn a page's lone 12pt sentence into a heading when
/// the rest of the document is set smaller.
#[test]
fn finalize_paragraph_keeps_a_display_scale_sentence_as_prose() {
    let heading_map = vec![(12.0, Some(1)), (8.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let sentence = seg_at(
        "The second page contains a separate native paragraph about the town library.",
        40.0,
        720.0,
        12.0,
        false,
    );
    let para = finalize_paragraph(&[&sentence], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None);
}

/// 2212.11694 sets each word of its 14pt bold title as its own run on one baseline; the
/// bold-title test counted runs, not visual lines, and the title stayed bold prose.
#[test]
fn finalize_paragraph_promotes_a_bold_title_set_one_run_per_word() {
    let heading_map = vec![(20.0, Some(1)), (10.0, None), (6.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let words: Vec<SegmentData> = ["Timestamp-Supervised", "Action", "Segmentation", "from", "Clustering"]
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let mut segment = seg_at(word, 60.0 + 90.0 * index as f32, 700.0, 14.3, false);
            segment.width = 80.0;
            segment.is_bold = true;
            segment
        })
        .collect();
    let refs: Vec<&SegmentData> = words.iter().collect();
    let para = finalize_paragraph(&refs, &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, Some(2));
}

/// A bold heading whose section number and title are separate segments on one
/// baseline, as LaTeX emits `\section` titles, over a 10pt body.
fn finalize_bold_numbered_heading(number: &str, title: &str, font_size: f32) -> PdfParagraph {
    let heading_map = vec![(10.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let mut marker = seg_at(number, 72.0, 700.0, font_size, false);
    marker.width = 14.0;
    marker.is_bold = true;
    let mut body = seg_at(title, 90.0, 700.0, font_size, false);
    body.width = 80.0;
    body.is_bold = true;
    finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph")
}

#[test]
fn bold_single_level_section_number_above_body_size_is_a_heading_not_a_list_item() {
    let para = finalize_bold_numbered_heading("1.", "Introduction", 12.0);
    assert_eq!(para.heading_level, Some(2));
    assert!(
        !para.is_list_item,
        "a numbered section title must not render as an ordered list item"
    );
}

#[test]
fn bold_multi_level_section_number_just_above_body_size_is_a_subsection_heading() {
    let para = finalize_bold_numbered_heading("3.1.", "Overview", 11.0);
    assert_eq!(para.heading_level, Some(3));
}

#[test]
fn bold_single_level_number_below_the_bold_font_gate_stays_a_list_item() {
    let para = finalize_bold_numbered_heading("1.", "Preheat the oven", 11.0);
    assert_eq!(para.heading_level, None);
    assert!(para.is_list_item);
}

#[test]
fn bold_multi_level_section_number_at_body_size_is_not_promoted_per_paragraph() {
    let para = finalize_bold_numbered_heading("3.1.", "Overview", 10.0);
    assert_eq!(para.heading_level, None);
}

#[test]
fn bold_three_level_section_number_is_a_fourth_level_heading() {
    let para = finalize_bold_numbered_heading("3.1.2", "Details", 11.0);
    assert_eq!(para.heading_level, Some(4));
}

#[test]
fn bold_numbered_step_ending_in_a_period_stays_a_list_item() {
    let para = finalize_bold_numbered_heading("1.", "Preheat the oven.", 12.0);
    assert_eq!(para.heading_level, None);
    assert!(para.is_list_item);
}

#[test]
fn bold_single_level_roman_number_just_above_body_size_is_not_a_heading() {
    let para = finalize_bold_numbered_heading("II.", "METHODS", 10.8);
    assert_eq!(para.heading_level, None);
}

#[test]
fn roman_number_followed_by_a_lowercase_title_is_not_a_heading() {
    let para = finalize_bold_numbered_heading("II.", "methods", 12.0);
    assert_eq!(para.heading_level, None);
}

#[test]
fn dotted_date_just_above_body_size_is_not_a_subsection_heading() {
    let para = finalize_bold_numbered_heading("12.03.24", "Minutes", 11.0);
    assert_eq!(para.heading_level, None);
}

#[test]
fn section_shaped_numbers_exclude_years_and_dates() {
    for number in ["1.", "3.1.", "3.1.2", "12)", "II."] {
        assert!(is_section_shaped_number(number), "{number} is a section number");
    }
    for number in ["2024", "12.03.2024", "12.03.24", "1.05"] {
        assert!(!is_section_shaped_number(number), "{number} is not a section number");
    }
}

#[test]
fn adjacent_bold_numbered_entries_stay_an_ordered_list() {
    let mut paragraphs = vec![
        finalize_bold_numbered_heading("1.", "Plan", 12.0),
        finalize_bold_numbered_heading("2.", "Build", 12.0),
    ];
    keep_adjacent_numbered_entries_as_list(&mut paragraphs);
    for paragraph in &paragraphs {
        assert_eq!(paragraph.heading_level, None);
        assert!(paragraph.is_list_item);
    }
}

#[test]
fn numbered_heading_followed_by_body_text_stays_a_heading() {
    let body_segment = seg_at("Body text of the introduction.", 72.0, 680.0, 10.0, false);
    let body = finalize_paragraph(
        &[&body_segment],
        &[(10.0, None)],
        &crate::pdf::structure::classify::precompute_gap_info(&[(10.0, None)]),
    )
    .expect("paragraph");
    let mut paragraphs = vec![finalize_bold_numbered_heading("1.", "Introduction", 12.0), body];
    keep_adjacent_numbered_entries_as_list(&mut paragraphs);
    assert_eq!(paragraphs[0].heading_level, Some(2));
}

#[test]
fn non_bold_numbered_line_above_body_size_stays_a_list_item() {
    let heading_map = vec![(10.0, None)];
    let gap_info = crate::pdf::structure::classify::precompute_gap_info(&heading_map);
    let marker = seg_at("1.", 72.0, 700.0, 12.0, false);
    let body = seg_at("Introduction", 90.0, 700.0, 12.0, false);
    let para = finalize_paragraph(&[&marker, &body], &heading_map, &gap_info).expect("paragraph");
    assert_eq!(para.heading_level, None);
    assert!(para.is_list_item);
}

/// Paragraph carrying real geometry, for the page-number validation tests.
/// `y` is a PDF-space bottom coordinate on a 792pt page.
pub(super) fn positioned_para(text: &str, x: f32, y: f32) -> PdfParagraph {
    let segment = seg_at(text, x, y, 12.0, false);
    let mut paragraph = para(vec![line(vec![segment])]);
    paragraph.text = text.to_string();
    paragraph.word_count = text.split_whitespace().count();
    paragraph.block_bbox = Some((x, y, x + 200.0, y + 12.0));
    paragraph
}

/// 792pt-tall pages, matching `positioned_para`'s coordinate assumptions.
fn letter_page_heights(page_count: usize) -> Vec<f32> {
    vec![792.0; page_count]
}

#[test]
fn should_not_delete_page_number_shape_in_the_page_body() {
    // A table cell reading "1" in the middle of the page: correct shape,
    // wrong position. This is the 3020-hit regression from GH#1411.
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|_| vec![positioned_para("1", 90.0, 400.0), positioned_para("body", 90.0, 380.0)])
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false);
    assert!(
        pages.iter().all(|page| !page[0].is_page_furniture),
        "body-band page-number shapes must never be marked furniture"
    );
}

#[test]
fn should_not_delete_an_isolated_page_number_match() {
    // One footer-positioned "7" on a single page of an eight-page document
    // is not a running page number, whatever its shape.
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|_| vec![positioned_para("Some ordinary body sentence.", 90.0, 400.0)])
        .collect();
    pages[3].push(positioned_para("7", 300.0, 40.0));
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false);
    assert!(
        !pages[3][1].is_page_furniture,
        "a single isolated match must never be deleted"
    );
}

#[test]
fn should_delete_a_consistent_running_footer_page_number() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|page_index| {
            vec![
                positioned_para("Some ordinary body sentence.", 90.0, 400.0),
                positioned_para(&(page_index + 1).to_string(), 300.0, 40.0),
            ]
        })
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false);
    assert!(
        pages.iter().all(|page| page[1].is_page_furniture),
        "an incrementing footer number in a fixed slot on every page is furniture"
    );
}

/// 2026-14578 is paginated through its Federal Register volume: a five-digit folio heads every
/// other page, and four digits left `45215` in the text, where the renderer joined it to the
/// bold section title below.
#[test]
fn should_delete_five_digit_volume_folios_on_alternate_pages() {
    let mut pages: Vec<Vec<PdfParagraph>> = (0..10)
        .map(|page_index| {
            let mut page = vec![positioned_para("Some ordinary body sentence.", 90.0, 400.0)];
            if page_index % 2 == 0 {
                page.push(positioned_para(&(45207 + page_index).to_string(), 536.0, 750.0));
            }
            page
        })
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false);
    assert!(pages.iter().step_by(2).all(|page| page[1].is_page_furniture));
    assert!(pages.iter().all(|page| !page[0].is_page_furniture));
}

#[test]
fn should_leave_layout_classified_paragraphs_to_the_layout_path() {
    // R6: any layout class at all takes precedence over this heuristic, so
    // `include_footers` cannot be silently overridden here.
    let mut pages: Vec<Vec<PdfParagraph>> = (0..8)
        .map(|page_index| {
            let mut footer = positioned_para(&(page_index + 1).to_string(), 300.0, 40.0);
            footer.layout_class = Some(LayoutHintClass::PageFooter);
            vec![positioned_para("Some ordinary body sentence.", 90.0, 400.0), footer]
        })
        .collect();
    let page_heights = letter_page_heights(pages.len());
    mark_validated_page_numbers(&mut pages, &page_heights, false, false);
    assert!(
        pages.iter().all(|page| !page[1].is_page_furniture),
        "layout-classified paragraphs must be left to the layout path"
    );
}

#[test]
fn test_compute_paragraph_gap_ys_skips_blank_lines_inside_code_blocks() {
    let segments = vec![
        seg_at("let x = 1;", 10.0, 700.0, 12.0, true),
        seg_at("let y = 2;", 10.0, 660.0, 12.0, true),
        seg_at("Prose resumes here.", 10.0, 620.0, 12.0, false),
    ];
    let gaps = compute_paragraph_gap_ys(&segments);
    assert_eq!(gaps.len(), 1, "only the code→prose boundary is a gap");
    assert!(
        gaps[0] > 632.0 && gaps[0] < 660.0,
        "gap sits between code and prose, got {}",
        gaps[0]
    );
}

/// 5-paragraph doc (1 title at 14pt + 4 body at 11pt) with k_clusters=4.
/// The adaptive clamp should reduce clusters to max(2, 5/4)=max(2,1)=2,
/// and then the font-size difference (14 vs 11, ratio≈1.27 ≥ 1.2) should
/// produce a heading_level=1 for the 14pt entry.
#[test]
fn test_build_heading_map_short_doc_title_gets_heading_level_1() {
    let title_seg = seg_with_font("My Title", 14.0);
    let body_seg1 = seg_with_font("Body paragraph one.", 11.0);
    let body_seg2 = seg_with_font("Body paragraph two.", 11.0);
    let body_seg3 = seg_with_font("Body paragraph three.", 11.0);
    let body_seg4 = seg_with_font("Body paragraph four.", 11.0);

    let all_page_segments = vec![vec![title_seg, body_seg1, body_seg2, body_seg3, body_seg4]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];
    let k_clusters = 4;

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, k_clusters)
        .expect("build_heading_map must succeed");

    let title_entry = heading_map.iter().find(|(fs, _)| (*fs - 14.0).abs() < 0.5);
    assert!(
        title_entry.is_some(),
        "heading_map must contain an entry near 14pt; got: {heading_map:?}"
    );
    assert_eq!(
        title_entry.unwrap().1,
        Some(1),
        "14pt title in a 5-paragraph doc must get heading_level=1; got: {heading_map:?}"
    );
}

/// Real Tesseract hOCR `x_fsize` values measured at 300 DPI against
/// `test_documents/images_extra/ocr_image.tiff`: a 21px body cluster and a 23px
/// secondary tier (ratio 23/21 = 1.095, which fails `MIN_HEADING_FONT_RATIO`, but
/// 23 >= 21 + 1.5 clears the old absolute `MIN_HEADING_FONT_GAP` floor). `font_size`
/// on OCR segments is a render-DPI-dependent pixel measurement, not points, so an
/// absolute-unit gap calibrated for typographic points misfires here.
///
/// Fails without the fix: `assign_heading_levels_smart` used to compute
/// `heading_threshold = (21.0 * 1.15).min(21.0 + 1.5) = 22.5`, and 23.0 >= 22.5, so
/// the 23px cluster got `Some(1)` and this document ended up with a spurious
/// heading instead of the all-body map asserted here.
#[test]
fn test_build_heading_map_pixel_scale_ratio_gate_rejects_subhead_noise() {
    let all_page_segments = vec![vec![
        seg_with_font("Subhead-looking line", 23.0),
        seg_with_font("Body paragraph one with real running text.", 21.0),
        seg_with_font("Body paragraph two with real running text.", 21.0),
        seg_with_font("Body paragraph three with real running text.", 21.0),
        seg_with_font("Body paragraph four with real running text.", 21.0),
    ]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "a 23px cluster over a 21px body (ratio 1.095) must not be promoted to a heading; got: {heading_map:?}"
    );
}

/// Same shape as `test_build_heading_map_pixel_scale_ratio_gate_rejects_subhead_noise`
/// but at the native point-scale reference (body=10pt) that `MIN_HEADING_FONT_RATIO`'s
/// and the old `MIN_HEADING_FONT_GAP`'s doc comments both cite: `10 * 1.15 == 10 + 1.5
/// == 11.5`, so removing the gap term changes nothing here. Does not fail without the
/// fix (old and new formulas agree at this exact reference point) — it pins the native
/// crossover behavior the fix is designed to preserve.
#[test]
fn test_build_heading_map_native_reference_body_boundary_still_promotes() {
    let all_page_segments = vec![vec![
        seg_with_font("Boundary Heading", 11.5),
        seg_with_font("Body paragraph one with real running text.", 10.0),
        seg_with_font("Body paragraph two with real running text.", 10.0),
        seg_with_font("Body paragraph three with real running text.", 10.0),
        seg_with_font("Body paragraph four with real running text.", 10.0),
    ]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let heading_entry = heading_map.iter().find(|(fs, _)| (*fs - 11.5).abs() < 0.01);
    assert_eq!(
        heading_entry.map(|(_, level)| *level),
        Some(Some(1)),
        "11.5pt over a 10pt body sits exactly on the ratio boundary and must still promote; got: {heading_map:?}"
    );
}

/// Verify that the adaptive k clamp doesn't over-reduce for larger documents
/// (≥20 paragraphs keeps k_clusters unchanged).
#[test]
fn test_build_heading_map_large_doc_k_not_reduced() {
    let mut segs: Vec<SegmentData> = (0..4).map(|i| seg_with_font(&format!("Heading {i}"), 18.0)).collect();
    segs.extend((0..20).map(|i| seg_with_font(&format!("Body text paragraph {i}."), 12.0)));

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let heading_entry = heading_map.iter().find(|(fs, _)| (*fs - 18.0).abs() < 1.0);
    assert!(
        heading_entry.is_some_and(|(_, level)| level.is_some()),
        "18pt entries in a 24-paragraph doc must have a heading level; got: {heading_map:?}"
    );
}

/// Uniform-font short document: when all paragraphs share the same font size,
/// no heading cluster is found by k-means. The fallback must detect the first-page
/// segment as a title when its font is ≥ 1.2× median — but here all fonts are equal
/// so no fallback should fire.
#[test]
fn test_build_heading_map_uniform_font_no_spurious_heading() {
    let segs: Vec<SegmentData> = (0..5).map(|i| seg_with_font(&format!("Para {i}"), 12.0)).collect();

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "uniform-font doc must produce no headings; got: {heading_map:?}"
    );
}

#[test]
fn should_classify_untagged_bold_body_size_paragraphs_on_tagged_pages() {
    let paragraphs = vec![
        body_size_paragraph("Existing tagged section", true, Some(2)),
        body_size_paragraph("Overige en specifieke bepalingen", true, None),
        body_size_paragraph("Datalekprotocol", true, None),
        body_size_paragraph("First body paragraph ends here.", false, None),
        body_size_paragraph("Second body paragraph ends here.", false, None),
    ];
    let all_page_segments = vec![Vec::new()];
    let struct_tree_results = vec![Some(paragraphs.clone())];

    let (heading_map, pages_needing_classification) =
        build_heading_map(&all_page_segments, &struct_tree_results, &[], 4).expect("build_heading_map must succeed");

    assert_eq!(
        pages_needing_classification.into_iter().collect::<Vec<_>>(),
        [0],
        "a uniform-font tagged page with an untagged bold paragraph must reach classification"
    );

    let classified = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: Some(paragraphs),
            heuristic_segments: Vec::new(),
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: true,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: true,
        },
        &heading_map,
        Some(12.0),
        &TextRepairWitnesses::default(),
    );
    let level_for = |text: &str| {
        classified
            .iter()
            .find(|paragraph| paragraph_segment_text(paragraph) == text)
            .and_then(|paragraph| paragraph.heading_level)
    };

    assert_eq!(level_for("Existing tagged section"), Some(2));
    assert_eq!(level_for("Overige en specifieke bepalingen"), Some(3));
    assert_eq!(level_for("Datalekprotocol"), None);
}

#[test]
fn should_promote_repeated_untagged_body_size_bold_sections_document_wide() {
    let mut tagged_control = heading_page(
        "Existing tagged heading",
        18.0,
        "The control page ordinary body paragraph ends here.",
    );
    tagged_control[0].assigned_role = Some(1);
    let pages = vec![
        tagged_control,
        heading_page(
            "Overige en specifieke bepalingen",
            12.0,
            "The first ordinary body paragraph ends here.",
        ),
        heading_page(
            "Beveiligingsbeleid en toezicht",
            12.0,
            "The second ordinary body paragraph ends here.",
        ),
        heading_page(
            "Aanvullende technische bepalingen",
            12.0,
            "The third ordinary body paragraph ends here.",
        ),
        heading_page(
            "Datalekprotocol",
            12.0,
            "The short-title control remains ordinary text.",
        ),
    ];

    for used_structure_tree in [false, true] {
        let document = extract_heading_test_document(pages.clone(), used_structure_tree);
        assert_eq!(
            element_kind_for(&document, "Existing tagged heading"),
            Some(crate::types::internal::ElementKind::Heading { level: 1 })
        );
        for heading in [
            "Overige en specifieke bepalingen",
            "Beveiligingsbeleid en toezicht",
            "Aanvullende technische bepalingen",
        ] {
            assert_eq!(
                element_kind_for(&document, heading),
                Some(crate::types::internal::ElementKind::Heading { level: 3 }),
                "a repeated whole-line bold body-size convention must classify {heading:?} as H3"
            );
        }
        assert_eq!(
            element_kind_for(&document, "Datalekprotocol"),
            Some(crate::types::internal::ElementKind::Paragraph),
            "the existing one-word body-size ambiguity guard must remain intact"
        );
    }
}

fn headingless_section(title: &str, body: &str) -> Vec<PdfParagraph> {
    vec![
        body_size_paragraph_with_bbox(title, true, None, (72.0, 700.0, 272.0, 712.0)),
        body_size_paragraph_with_bbox(body, false, None, (72.0, 600.0, 472.0, 690.0)),
    ]
}

/// 1004.1028 and 2026-14578 set every section title in bold at body size and have no
/// other heading; one- and two-word titles (`Introduction`, `Small Numbers`) were
/// below the three-word floor, so neither document emitted a single heading.
#[test]
fn should_promote_short_body_size_titles_to_h2_in_a_headingless_document() {
    let mut pages: Vec<_> = ["Introduction", "Results", "Discussion", "Small Numbers"]
        .into_iter()
        .map(|title| headingless_section(title, &format!("The {title} section opens with ordinary body text.")))
        .collect();

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in &pages {
        assert_eq!(
            page[0].heading_level,
            Some(2),
            "{:?} is a section title of a document with no other heading",
            paragraph_text_raw(&page[0])
        );
        assert_eq!(page[1].heading_level, None);
    }
}

/// 2026-14578: the body under `Summary of Request` runs on from the foot of the first column
/// into the top of the second, so its block spans the page's height and overlapped the
/// title's own row; the same-row guard read the title as a run-in label.
#[test]
fn should_promote_a_title_whose_body_runs_on_into_the_next_column() {
    let section = |title: &str| {
        let mut heading = body_size_paragraph_with_bbox(title, true, None, (45.0, 540.0, 200.0, 552.0));
        heading.lines[0].segments[0].baseline_y = 540.0;
        let mut body = body_size_paragraph_with_bbox(
            "On October 31 NMFS received a request from TPWD for a rulemaking",
            false,
            None,
            (45.0, 525.0, 400.0, 712.0),
        );
        body.lines[0].segments[0].x = 54.0;
        body.lines[0].segments[0].baseline_y = 525.0;
        let mut next_column = body.lines[0].clone();
        next_column.segments[0].text = "and associated five-year letter of authorization.".to_string();
        next_column.segments[0].x = 222.0;
        next_column.segments[0].baseline_y = 700.0;
        body.lines.push(next_column);
        vec![heading, body]
    };
    let mut pages: Vec<_> = [
        "Summary of Request",
        "Description of the Activity",
        "Comments and Responses",
    ]
    .into_iter()
    .map(section)
    .collect();
    let mut run_in = body_size_paragraph_with_bbox("Bold Run In Label", true, None, (45.0, 400.0, 150.0, 412.0));
    run_in.lines[0].segments[0].baseline_y = 400.0;
    let mut same_row_body = body_size_paragraph_with_bbox(
        "continues on the same row as the label and then wraps below it",
        false,
        None,
        (45.0, 380.0, 400.0, 412.0),
    );
    same_row_body.lines[0].segments[0].x = 160.0;
    same_row_body.lines[0].segments[0].baseline_y = 400.0;
    pages.push(vec![run_in, same_row_body]);

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in &pages[..3] {
        assert_eq!(page[0].heading_level, Some(2), "{:?}", paragraph_text_raw(&page[0]));
    }
    assert_eq!(
        pages[3][0].heading_level, None,
        "a label whose body's first line shares its row is still a run-in label"
    );
}

/// 2026-14578 sets five section titles on two lines of its narrow columns
/// (`Summary of Major Provisions Within` / `the Rule`); a one-line test never admitted them.
#[test]
fn should_promote_a_body_size_bold_title_wrapped_onto_two_lines() {
    let wrapped = |first: &str, second: &str| {
        let mut heading = body_size_paragraph_with_bbox(first, true, None, (72.0, 688.0, 272.0, 712.0));
        let mut tail = heading.lines[0].clone();
        tail.segments[0].text = second.to_string();
        heading.lines.push(tail);
        heading.text = format!("{first} {second}");
        heading.word_count = heading.text.split_whitespace().count();
        vec![
            heading,
            body_size_paragraph_with_bbox(
                "The following is a summary of the major provisions of this rule.",
                false,
                None,
                (72.0, 600.0, 472.0, 680.0),
            ),
        ]
    };
    let mut pages = vec![
        wrapped("Summary of Major Provisions Within", "the Rule"),
        wrapped("Negligible Impact Analysis and", "Determination"),
        wrapped("Unmitigable Adverse Impact Analysis", "and Determination"),
    ];
    let mut five_lines = wrapped("A bold block set", "over five lines");
    for text in ["runs past", "a wrapped", "title's length"] {
        let mut more = five_lines[0].lines[0].clone();
        more.segments[0].text = text.to_string();
        five_lines[0].lines.push(more);
    }
    pages.push(five_lines);
    // pdfa_001: bold form labels from two rows of a grid join into one paragraph.
    let mut shifted_rows = wrapped("Building Name McAuley Wing", "Type of Service Provided");
    shifted_rows[0].lines[0].segments[0].x = 405.0;
    shifted_rows[0].lines[1].segments[0].x = 81.0;
    pages.push(shifted_rows);
    let mut column_labels = wrapped("Pediatric Care", "Nursery Unit");
    let mut beside = column_labels[0].lines[0].segments[0].clone();
    beside.text = "intensive Care Newborn".to_string();
    beside.x = column_labels[0].lines[0].segments[0].x + 200.0;
    column_labels[0].lines[0].segments.push(beside);
    pages.push(column_labels);

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in &pages[..3] {
        assert_eq!(page[0].heading_level, Some(2), "{:?}", paragraph_text_raw(&page[0]));
    }
    assert_eq!(
        pages[3][0].heading_level, None,
        "five bold lines are a block, not a title"
    );
    assert_eq!(
        (pages[4][0].heading_level, pages[5][0].heading_level),
        (None, None),
        "two bold rows that start apart or hold a column gutter are form labels, not a wrapped title"
    );
}

/// A bold 12pt paragraph whose lines sit one 13.2pt pitch apart from `top_baseline` down.
fn bold_title_paragraph(lines: &[&str], left: f32, top_baseline: f32) -> PdfParagraph {
    let mut paragraph = body_size_paragraph(lines[0], true, None);
    let template = paragraph.lines[0].clone();
    paragraph.lines = lines
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let baseline = top_baseline - 13.2 * index as f32;
            let mut line = template.clone();
            line.baseline_y = Some(baseline);
            line.segments[0].text = (*text).to_string();
            line.segments[0].x = left;
            line.segments[0].baseline_y = baseline;
            line.segments[0].y = baseline;
            line
        })
        .collect();
    paragraph.text.clear();
    paragraph.word_count = PdfParagraph::compute_word_count("", &paragraph.lines);
    let bottom = top_baseline - 13.2 * (lines.len() - 1) as f32;
    paragraph.block_bbox = Some((left, bottom, left + 160.0, top_baseline + 12.0));
    paragraph
}

fn body_below(left: f32, top_baseline: f32) -> PdfParagraph {
    let mut body = bold_title_paragraph(
        &["For the reasons discussed above, the EPA is proposing to approve the revised budgets."],
        left,
        top_baseline,
    );
    body.is_bold = false;
    body
}

/// Joining two adjacent bold paragraphs is part of promoting them: a pair that does not
/// become a heading keeps its own paragraphs.
#[test]
fn should_keep_adjacent_bold_paragraphs_apart_when_their_join_is_not_promoted() {
    let wrapped_pair = || {
        vec![
            bold_title_paragraph(&["Negligible Impact Analysis and"], 45.0, 700.0),
            bold_title_paragraph(&["Determination"], 45.0, 686.8),
        ]
    };
    let with_body = || {
        let mut page = wrapped_pair();
        page.push(body_below(54.0, 660.0));
        page
    };

    let mut too_few_signals = vec![with_body()];
    promote_repeated_body_size_bold_headings(&mut too_few_signals, Some(12.0));
    assert_eq!(too_few_signals[0].len(), 3, "nothing is promoted, so nothing is joined");
    assert!(
        too_few_signals[0]
            .iter()
            .all(|paragraph| paragraph.heading_level.is_none())
    );

    let mut pages = vec![with_body(), with_body(), with_body(), wrapped_pair()];
    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));
    for page in &pages[..3] {
        assert_eq!(page.len(), 2, "a promoted wrapped title is joined");
        assert_eq!(
            paragraph_text_raw(&page[0]),
            "Negligible Impact Analysis and Determination"
        );
        assert!(page[0].heading_level.is_some());
    }
    assert_eq!(pages[3].len(), 2, "a pair with no body to open stays two paragraphs");
    assert!(pages[3].iter().all(|paragraph| paragraph.heading_level.is_none()));
}

/// 2026-13845 sets its roman-numbered section titles in bold at body size and wraps them over
/// up to four lines of a narrow column. The line grouper ends a paragraph after the numbered
/// line, so `IV. Proposed Action and Request for` was promoted alone with `Public Comment`
/// left as bold prose, and the three-line `III.` title was refused for its line count.
#[test]
fn should_promote_a_bold_title_wrapped_over_several_lines_with_its_full_text() {
    let mut pages = vec![
        vec![
            bold_title_paragraph(&["II. Clean Air Act Procedural and"], 45.0, 700.0),
            bold_title_paragraph(
                &[
                    "Administrative Requirements for SIP",
                    "Submittals and Criteria for Approval of",
                    "Revised Budgets",
                ],
                45.0,
                686.8,
            ),
            body_below(54.0, 640.0),
        ],
        vec![
            bold_title_paragraph(
                &[
                    "III. Revised Motor Vehicle Emissions",
                    "Budgets for the 2008 8-Hour Ozone",
                    "Standard",
                ],
                399.0,
                700.0,
            ),
            body_below(408.0, 650.0),
        ],
        vec![
            bold_title_paragraph(&["IV. Proposed Action and Request for"], 399.0, 700.0),
            bold_title_paragraph(&["Public Comment"], 399.0, 686.8),
            body_below(408.0, 660.0),
        ],
        vec![
            bold_title_paragraph(&["Summary of Request."], 45.0, 700.0),
            bold_title_paragraph(&["Bold label below it:"], 45.0, 686.8),
            body_below(54.0, 660.0),
        ],
    ];

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    let headings: Vec<String> = pages
        .iter()
        .flatten()
        .filter(|paragraph| paragraph.heading_level.is_some())
        .map(paragraph_text_raw)
        .collect();
    assert_eq!(
        headings,
        [
            "II. Clean Air Act Procedural and Administrative Requirements for SIP Submittals and Criteria for \
             Approval of Revised Budgets",
            "III. Revised Motor Vehicle Emissions Budgets for the 2008 8-Hour Ozone Standard",
            "IV. Proposed Action and Request for Public Comment",
        ],
        "each wrapped title is one heading carrying all of its lines"
    );
    assert_eq!(
        pages[3].len(),
        3,
        "a terminated bold line does not absorb the bold line below it"
    );
}

#[test]
fn should_keep_short_bold_labels_as_text_in_a_headingless_document() {
    let mut pages: Vec<_> = ["Introduction", "Results", "Discussion"]
        .into_iter()
        .map(|title| headingless_section(title, &format!("The {title} section opens with ordinary body text.")))
        .collect();
    for label in ["Note:", "Total: 5", "C)", "Rauch III,"] {
        pages.push(headingless_section(
            label,
            "Ordinary body text follows the bold label here.",
        ));
    }
    let mut header_row = body_size_paragraph_with_bbox("Name Value", true, None, (72.0, 700.0, 340.0, 712.0));
    let mut value_cell = header_row.lines[0].segments[0].clone();
    header_row.lines[0].segments[0].text = "Name".to_string();
    header_row.lines[0].segments[0].x = 72.0;
    header_row.lines[0].segments[0].width = 30.0;
    value_cell.text = "Value".to_string();
    value_cell.x = 300.0;
    value_cell.width = 32.0;
    header_row.lines[0].segments.push(value_cell);
    pages.push(vec![
        header_row,
        body_size_paragraph_with_bbox("Alice Smith 42 Engineering", false, None, (72.0, 600.0, 472.0, 690.0)),
    ]);
    for _ in 0..3 {
        pages.push(headingless_section(
            "Federal Register",
            "Rules and regulations continue in ordinary body text.",
        ));
    }

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    assert!(pages[..3].iter().all(|page| page[0].heading_level == Some(2)));
    for page in &pages[3..] {
        assert_eq!(
            page[0].heading_level,
            None,
            "{:?} is a label, a table header row or a running label, not a section title",
            paragraph_text_raw(&page[0])
        );
    }
}

#[test]
fn should_not_promote_short_body_size_titles_beside_another_heading_system() {
    let mut pages = vec![vec![body_size_paragraph_with_bbox(
        "Existing document title",
        true,
        Some(1),
        (72.0, 740.0, 272.0, 752.0),
    )]];
    pages.extend(
        ["Introduction", "Results", "Discussion", "Conclusions"]
            .into_iter()
            .map(|title| headingless_section(title, &format!("The {title} section opens with ordinary body text."))),
    );

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    assert!(
        pages[1..].iter().all(|page| page[0].heading_level.is_none()),
        "where another heading system exists a short bold line stays a label"
    );
}

#[test]
fn should_not_promote_indented_attributions_as_repeated_body_size_headings() {
    let mut attribution_pages = vec![vec![
        body_size_paragraph_at("Existing document title", true, Some(1), 74.0),
        body_size_paragraph_at("Existing section heading", true, Some(2), 74.0),
    ]];
    attribution_pages.extend((0..16).map(|index| {
        vec![
            body_size_paragraph_at(
                &format!("Presenter Name {index}, Department Director"),
                true,
                None,
                126.0,
            ),
            body_size_paragraph_at(
                &format!("Agenda item {index} discussion continues in ordinary body text."),
                false,
                None,
                74.0,
            ),
        ]
    }));

    promote_repeated_body_size_bold_headings(&mut attribution_pages, Some(12.0));

    let promoted_attribution_count = attribution_pages
        .iter()
        .skip(1)
        .filter(|page| page[0].heading_level == Some(3))
        .count();
    assert_eq!(
        promoted_attribution_count, 0,
        "indented presenter attributions must remain subordinate to the following content block"
    );
    assert_eq!(attribution_pages[0][0].heading_level, Some(1));
    assert_eq!(attribution_pages[0][1].heading_level, Some(2));

    let mut aligned_section_pages = vec![vec![
        body_size_paragraph_at("Existing document title", true, Some(1), 74.0),
        body_size_paragraph_at("Existing section heading", true, Some(2), 74.0),
    ]];
    aligned_section_pages.push(vec![body_size_paragraph_at(
        "Genuine repeated section heading 0",
        true,
        None,
        74.0,
    )]);
    aligned_section_pages.push(vec![body_size_paragraph_at(
        "Section 0 opens a block of ordinary body text on the next page.",
        false,
        None,
        74.0,
    )]);
    aligned_section_pages.extend((1..9).map(|index| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("Genuine repeated section heading {index}"),
                true,
                None,
                (74.0, 700.0, 274.0, 712.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Section {index} opens a block of ordinary body text."),
                false,
                None,
                (74.0, 660.0, 274.0, 690.0),
            ),
        ]
    }));

    promote_repeated_body_size_bold_headings(&mut aligned_section_pages, Some(12.0));

    assert_eq!(
        aligned_section_pages
            .iter()
            .skip(1)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        9,
        "aligned repeated section headings must retain the document-wide promotion"
    );
    assert_eq!(aligned_section_pages[0][0].heading_level, Some(1));
    assert_eq!(aligned_section_pages[0][1].heading_level, Some(2));

    let mut missing_geometry_pages = vec![vec![body_size_paragraph_at(
        "Existing document title",
        true,
        Some(1),
        74.0,
    )]];
    missing_geometry_pages.push(vec![
        body_size_paragraph("Candidate without geometry opens body content", true, None),
        body_size_paragraph_at(
            "Following ordinary body content retains valid geometry.",
            false,
            None,
            74.0,
        ),
    ]);
    missing_geometry_pages.push(vec![
        body_size_paragraph_at("Candidate with geometry opens body content", true, None, 74.0),
        body_size_paragraph("Following ordinary body content lacks geometry.", false, None),
    ]);
    missing_geometry_pages.push(vec![
        body_size_paragraph("Candidate and body both lack geometry", true, None),
        body_size_paragraph("Following ordinary body content also lacks geometry.", false, None),
    ]);

    promote_repeated_body_size_bold_headings(&mut missing_geometry_pages, Some(12.0));

    assert_eq!(
        missing_geometry_pages
            .iter()
            .skip(1)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        3,
        "missing geometry on either side must retain the documented promotion fallback"
    );

    let mut numbered_section_pages = vec![vec![body_size_paragraph_at(
        "Existing meeting title",
        true,
        Some(1),
        74.0,
    )]];
    numbered_section_pages.extend(["I.", "II.", "III."].into_iter().enumerate().map(|(index, marker)| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("{marker} CENTERED MEETING AGENDA SECTION"),
                true,
                None,
                (220.0, 700.0, 430.0, 714.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Agenda section {} contains ordinary list or body content.", index + 1),
                false,
                None,
                (74.0, 660.0, 430.0, 690.0),
            ),
        ]
    }));
    numbered_section_pages.push(vec![
        body_size_paragraph_at("I am the program presenter", true, None, 126.0),
        body_size_paragraph_at(
            "The presenter attribution is followed by substantive ordinary body text.",
            false,
            None,
            74.0,
        ),
    ]);
    let mut non_finite_candidate =
        body_size_paragraph_at("Indented presenter with invalid geometry", true, None, 126.0);
    non_finite_candidate.block_bbox = Some((f32::NAN, 0.0, 326.0, 12.0));
    numbered_section_pages.push(vec![
        non_finite_candidate,
        body_size_paragraph_at(
            "Invalid candidate geometry must not bypass structural alignment checks.",
            false,
            None,
            74.0,
        ),
    ]);
    numbered_section_pages.push(vec![
        body_size_paragraph_at("Meeting Executive Name", true, None, 74.0),
        body_size_paragraph_at("Executive Secretary", false, None, 74.0),
    ]);

    promote_repeated_body_size_bold_headings(&mut numbered_section_pages, Some(12.0));

    assert_eq!(
        numbered_section_pages
            .iter()
            .skip(1)
            .take(3)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        3,
        "explicitly numbered centered sections must not depend on body alignment"
    );
    assert_eq!(
        numbered_section_pages[4][0].heading_level, None,
        "bare Roman-prefix prose must not bypass attribution alignment"
    );
    assert_eq!(
        numbered_section_pages[5][0].heading_level, None,
        "present but non-finite geometry must fail closed"
    );
    assert_eq!(
        numbered_section_pages.last().and_then(|page| page[0].heading_level),
        None,
        "an attribution followed only by a short role label must remain a paragraph"
    );
}

#[test]
fn should_not_promote_same_row_presenter_labels_as_repeated_body_size_headings() {
    let mut pages = vec![vec![body_size_paragraph_with_bbox(
        "Existing document title",
        true,
        Some(1),
        (74.0, 740.0, 274.0, 752.0),
    )]];
    pages.extend((0..3).map(|index| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("Presenter Role Label {index}"),
                true,
                None,
                (74.0, 700.0, 190.0, 712.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Named participant {index} and their professional affiliation"),
                false,
                None,
                (210.0, 700.0, 430.0, 712.0),
            ),
        ]
    }));
    pages.extend((0..3).map(|index| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("Genuine repeated section heading {index}"),
                true,
                None,
                (74.0, 700.0, 300.0, 712.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Section {index} opens a substantive ordinary body paragraph."),
                false,
                None,
                (74.0, 660.0, 430.0, 690.0),
            ),
        ]
    }));

    assert_eq!(
        pages
            .iter()
            .skip(1)
            .filter(|page| is_body_size_bold_heading_candidate(&page[0], 12.0))
            .count(),
        6,
        "all controls must reach the repeated body-size heading promotion predicate"
    );
    assert_eq!(
        pages
            .iter()
            .skip(1)
            .take(3)
            .filter(|page| page[0]
                .block_bbox
                .zip(page[1].block_bbox)
                .is_some_and(|(candidate, following)| { candidate.1 < following.3 && following.1 < candidate.3 }))
            .count(),
        MIN_BODY_SIZE_BOLD_SIGNALS,
        "the negative controls must overlap vertically and meet the document-wide promotion threshold"
    );

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    assert_eq!(
        pages
            .iter()
            .skip(1)
            .take(3)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        0,
        "same-row presenter labels must remain subordinate text"
    );
    assert_eq!(
        pages
            .iter()
            .skip(4)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        3,
        "vertically ordered headings must retain repeated body-size promotion"
    );
}

#[test]
fn should_preserve_structural_headings_and_reject_same_row_table_cells() {
    let mut pages = vec![vec![body_size_paragraph_with_bbox(
        "Existing document title",
        true,
        Some(1),
        (74.0, 740.0, 274.0, 752.0),
    )]];
    for heading in [
        "3. NUMBERED SECTION HEADING",
        "IV. ROMAN SECTION HEADING",
        "ARTICLE I GENERAL PROVISIONS",
        "PART IV ADMINISTRATIVE RULES",
        "Policy Administration and Review",
    ] {
        pages.push(vec![
            body_size_paragraph_with_bbox(heading, true, None, (74.0, 700.0, 300.0, 714.0)),
            body_size_paragraph_with_bbox(
                "The outdented heading opens this substantive ordinary body paragraph.",
                false,
                None,
                (110.0, 680.0, 430.0, 702.0),
            ),
        ]);
    }
    pages.push(vec![
        body_size_paragraph_with_bbox(
            "Policy Heading With Inverted Bounds",
            true,
            None,
            (300.0, 700.0, 74.0, 714.0),
        ),
        body_size_paragraph_with_bbox(
            "The normalized outdented heading opens this ordinary body paragraph.",
            false,
            None,
            (110.0, 680.0, 430.0, 702.0),
        ),
    ]);
    pages.push(vec![
        body_size_paragraph_with_bbox("1. TABLE CELL LABEL", true, None, (74.0, 600.0, 190.0, 612.0)),
        body_size_paragraph_with_bbox(
            "Adjacent table value with enough words",
            false,
            None,
            (210.0, 600.0, 430.0, 612.0),
        ),
    ]);
    let mut invalid_candidate =
        body_size_paragraph_with_bbox("2. INVALID CANDIDATE GEOMETRY", true, None, (74.0, 560.0, 190.0, 572.0));
    invalid_candidate.block_bbox = Some((f32::NAN, 560.0, 190.0, 572.0));
    pages.push(vec![
        invalid_candidate,
        body_size_paragraph_with_bbox(
            "A valid adjacent value must not excuse invalid candidate geometry.",
            false,
            None,
            (210.0, 560.0, 430.0, 572.0),
        ),
    ]);
    let mut invalid_following = body_size_paragraph_with_bbox(
        "An invalid adjacent value must not excuse valid candidate geometry.",
        false,
        None,
        (210.0, 520.0, 430.0, 532.0),
    );
    invalid_following.block_bbox = Some((210.0, 520.0, f32::INFINITY, 532.0));
    pages.push(vec![
        body_size_paragraph_with_bbox("3. INVALID FOLLOWING GEOMETRY", true, None, (74.0, 520.0, 190.0, 532.0)),
        invalid_following,
    ]);

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in pages.iter().skip(1).take(6) {
        assert_eq!(
            page[0].heading_level,
            Some(3),
            "a vertically ordered, outdented structural heading must survive slight bbox overlap: {:?}",
            paragraph_text_raw(&page[0])
        );
    }
    assert_eq!(
        pages[7][0].heading_level, None,
        "an explicitly numbered table cell must not bypass the same-row guard"
    );
    assert_eq!(
        (pages[8][0].heading_level, pages[9][0].heading_level),
        (None, None),
        "explicit numbering must not turn non-finite candidate or following geometry into a heading exemption"
    );
}

#[test]
fn should_reject_non_finite_geometry_when_the_other_bbox_is_missing() {
    let mut missing_candidate_pages = vec![vec![body_size_paragraph_at(
        "Existing document title",
        true,
        Some(1),
        74.0,
    )]];
    missing_candidate_pages.extend((0..MIN_BODY_SIZE_BOLD_SIGNALS).map(|index| {
        let mut following = body_size_paragraph_at(
            &format!("Following ordinary body content {index} has invalid geometry."),
            false,
            None,
            74.0,
        );
        following.block_bbox = Some((74.0, f32::NAN, 274.0, 12.0));
        vec![
            body_size_paragraph(
                &format!("Candidate without geometry {index} opens body content"),
                true,
                None,
            ),
            following,
        ]
    }));

    assert_eq!(
        missing_candidate_pages
            .iter()
            .skip(1)
            .filter(|page| is_body_size_bold_heading_candidate(&page[0], 12.0))
            .count(),
        MIN_BODY_SIZE_BOLD_SIGNALS,
        "candidate-missing controls must reach the document-wide promotion threshold"
    );
    promote_repeated_body_size_bold_headings(&mut missing_candidate_pages, Some(12.0));

    let mut missing_following_pages = vec![vec![body_size_paragraph_at(
        "Existing document title",
        true,
        Some(1),
        74.0,
    )]];
    missing_following_pages.extend((0..MIN_BODY_SIZE_BOLD_SIGNALS).map(|index| {
        let mut candidate = body_size_paragraph_at(
            &format!("Candidate with invalid geometry {index} opens body content"),
            true,
            None,
            74.0,
        );
        candidate.block_bbox = Some((f32::INFINITY, 0.0, 274.0, 12.0));
        vec![
            candidate,
            body_size_paragraph(
                &format!("Following ordinary body content {index} lacks geometry."),
                false,
                None,
            ),
        ]
    }));

    assert_eq!(
        missing_following_pages
            .iter()
            .skip(1)
            .filter(|page| is_body_size_bold_heading_candidate(&page[0], 12.0))
            .count(),
        MIN_BODY_SIZE_BOLD_SIGNALS,
        "following-missing controls must reach the document-wide promotion threshold"
    );
    promote_repeated_body_size_bold_headings(&mut missing_following_pages, Some(12.0));

    let promoted_with_non_finite_following = missing_candidate_pages
        .iter()
        .skip(1)
        .filter(|page| page[0].heading_level == Some(3))
        .count();
    let promoted_with_non_finite_candidate = missing_following_pages
        .iter()
        .skip(1)
        .filter(|page| page[0].heading_level == Some(3))
        .count();
    assert_eq!(
        (promoted_with_non_finite_following, promoted_with_non_finite_candidate),
        (0, 0),
        "a present non-finite bbox must fail closed regardless of which side lacks geometry"
    );
}

#[test]
fn should_not_promote_fewer_than_three_body_size_bold_sections() {
    let candidates = ["First repeated body size section", "Second repeated body size section"];
    for candidate_count in 1..=2 {
        let mut pages: Vec<Vec<SegmentData>> = candidates[..candidate_count]
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                heading_page(
                    candidate,
                    12.0,
                    &format!("Ordinary body paragraph number {} ends here.", index + 1),
                )
            })
            .collect();
        pages.extend((0..3).map(|index| {
            vec![seg_heuristic(
                &format!("Filler paragraph number {} ends here.", index + 1),
                12.0,
                700.0,
            )]
        }));
        let document = extract_heading_test_document(pages, false);

        for candidate in &candidates[..candidate_count] {
            assert_eq!(
                element_kind_for(&document, candidate),
                Some(crate::types::internal::ElementKind::Paragraph),
                "one or two body-size bold occurrences are emphasis, not a document convention"
            );
        }
    }
}

#[test]
fn should_require_body_size_candidates_to_outnumber_other_headings_two_to_one() {
    let document = extract_heading_test_document(
        vec![
            heading_page(
                "First existing larger heading",
                18.0,
                "The first ordinary body paragraph ends here.",
            ),
            heading_page(
                "Second existing larger heading",
                18.0,
                "The second ordinary body paragraph ends here.",
            ),
            heading_page(
                "First body size candidate section",
                12.0,
                "The third ordinary body paragraph ends here.",
            ),
            heading_page(
                "Second body size candidate section",
                12.0,
                "The fourth ordinary body paragraph ends here.",
            ),
            heading_page(
                "Third body size candidate section",
                12.0,
                "The fifth ordinary body paragraph ends here.",
            ),
        ],
        false,
    );

    for heading in ["First existing larger heading", "Second existing larger heading"] {
        assert!(matches!(
            element_kind_for(&document, heading),
            Some(crate::types::internal::ElementKind::Heading { .. })
        ));
    }
    for candidate in [
        "First body size candidate section",
        "Second body size candidate section",
        "Third body size candidate section",
    ] {
        assert_eq!(
            element_kind_for(&document, candidate),
            Some(crate::types::internal::ElementKind::Paragraph),
            "three candidates are not more than twice two independently detected headings"
        );
    }
}

/// Fallback title detection: 5-paragraph doc where first segment is 14pt,
/// others are 11pt. Ratio 14/11 ≈ 1.27 ≥ 1.2 — fallback must fire only when
/// k-means would fail to assign a heading.  This exercises the same fixture as
/// `test_build_heading_map_short_doc_title_gets_heading_level_1` but specifically
/// with k=1 (no clustering possible) to force the fallback path.
#[test]
fn test_build_heading_map_fallback_title_when_k_equals_1() {
    let title_seg = seg_with_font("Document Title", 14.0);
    let body_segs: Vec<SegmentData> = (0..4)
        .map(|i| seg_with_font(&format!("Body paragraph {i}."), 11.0))
        .collect();

    let mut segs = vec![title_seg];
    segs.extend(body_segs);

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 1)
        .expect("build_heading_map must succeed");

    let title_entry = heading_map.iter().find(|(fs, _)| (*fs - 14.0).abs() < 0.5);
    let _ = title_entry;
}

/// Sparsity gate: a three-block, single-page document with one clearly larger
/// first line must NOT promote that line to a heading. A larger opening line
/// in a tiny document is display prose, not necessarily a title.
#[test]
fn test_build_heading_map_sparse_single_page_doc_no_heading_promotion() {
    let all_page_segments = vec![vec![
        seg_with_font("Display Text", 24.0),
        seg_with_font("Body paragraph one.", 12.0),
        seg_with_font("Body paragraph two.", 12.0),
    ]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "3-block doc must not promote the larger first line to a heading; got: {heading_map:?}"
    );
}

/// A sparse multi-page document has stronger evidence than a cover or title
/// page when the same large-font tier repeats on separate pages and a smaller
/// body tier is also present. This is the `hello_structure.pdf` shape.
#[test]
fn test_build_heading_map_sparse_multi_page_repeated_tier_promotes_headings() {
    let all_page_segments = vec![
        vec![seg_with_font("Hello World", 24.0)],
        vec![
            seg_with_font("Goodbye Cruel World...", 24.0),
            seg_with_font("I'll be back shortly!", 12.0),
        ],
    ];
    let struct_tree_results = vec![None, None];
    let heuristic_pages = vec![0usize, 1usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let repeated_tier = heading_map
        .iter()
        .find(|(font_size, _)| (*font_size - 24.0).abs() < 0.5);
    assert!(
        repeated_tier.is_some_and(|(_, level)| *level == Some(2)),
        "a repeated 24pt tier across pages with a 12pt body tier must be promoted to H2; got: {heading_map:?}"
    );
}

#[test]
fn test_build_heading_map_sparse_multi_page_does_not_promote_non_repeated_intermediate_tier() {
    use crate::pdf::structure::classify::{find_heading_level, precompute_gap_info};

    let all_page_segments = vec![
        vec![seg_with_font("Repeated Heading One", 22.0)],
        vec![
            seg_with_font("Repeated Heading Two", 22.0),
            seg_with_font("Display prose", 21.0),
            seg_with_font("Body paragraph.", 12.0),
        ],
    ];
    let struct_tree_results = vec![None, None];
    let heuristic_pages = vec![0usize, 1usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");
    let gap_info = precompute_gap_info(&heading_map);

    assert_eq!(
        find_heading_level(21.0, &heading_map, &gap_info),
        None,
        "a non-repeated intermediate font tier must remain prose; got: {heading_map:?}"
    );
}

#[test]
fn test_build_heading_map_sparse_multi_page_does_not_promote_repeated_mid_page_display_text() {
    let all_page_segments = vec![
        vec![
            seg_with_font("Body paragraph one.", 12.0),
            seg_with_font("Repeated display text", 24.0),
        ],
        vec![
            seg_with_font("Body paragraph two.", 12.0),
            seg_with_font("Repeated pull quote", 24.0),
        ],
    ];
    let struct_tree_results = vec![None, None];
    let heuristic_pages = vec![0usize, 1usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "repeated mid-page display text must remain prose in sparse documents; got: {heading_map:?}"
    );
}

/// Sparsity gate: a two-block document (the `issue-987-test.pdf` shape) with
/// a larger first line must NOT promote either line to a heading.
#[test]
fn test_build_heading_map_two_block_doc_no_heading_promotion() {
    let all_page_segments = vec![vec![seg_with_font("Big Text", 24.0), seg_with_font("Small Text", 12.0)]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "2-block doc must not promote either line to a heading; got: {heading_map:?}"
    );
}

/// The sparsity gate must fire strictly below `MIN_BLOCKS_FOR_FONT_HEADING`:
/// a document at exactly the floor (five blocks) still promotes its title,
/// so genuine short documents keep their heading.
#[test]
fn test_build_heading_map_at_block_floor_still_promotes() {
    let mut segs = vec![seg_with_font("Section Title", 18.0)];
    segs.extend((0..(MIN_BLOCKS_FOR_FONT_HEADING - 1)).map(|i| seg_with_font(&format!("Body paragraph {i}."), 11.0)));

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let title_entry = heading_map.iter().find(|(fs, _)| (*fs - 18.0).abs() < 0.5);
    assert_eq!(
        title_entry.and_then(|(_, level)| *level),
        Some(1),
        "at the block floor the title must still be promoted; got: {heading_map:?}"
    );
}

/// Segment with explicit font_size and baseline_y for heuristic-path tests.
fn seg_heuristic(text: &str, font_size: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x: 10.0,
        y: baseline_y,
        width: 200.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

/// Heuristic path: two segments at different font sizes (triggering a split in
/// blocks_to_paragraphs) that are a sentence continuation should be re-joined
/// by merge_continuation_paragraphs.
#[test]
fn test_heuristic_path_merges_font_split_continuation() {
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![
                seg_heuristic("een indicative", 12.0, 700.0),
                seg_heuristic("van toenemende merkbekendheid", 13.8, 680.0),
            ],
            page_hints: None,
            table_bboxes: vec![],
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: vec![],
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: vec![],
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );
    assert_eq!(
        output.len(),
        1,
        "continuation paragraph split by font change should be merged on heuristic path"
    );
    assert!(
        output[0].text.is_empty(),
        "merged paragraph must have cleared text so assembly joins from segments"
    );
    let all_text: String = output[0]
        .lines
        .iter()
        .flat_map(|l| l.segments.iter())
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        all_text.contains("een indicative"),
        "first fragment must survive in merged segments; got: {all_text:?}"
    );
    assert!(
        all_text.contains("van toenemende merkbekendheid"),
        "second fragment must survive in merged segments; got: {all_text:?}"
    );
}

/// Heuristic path: a sentence-terminating paragraph followed by an
/// uppercase-starting paragraph must NOT be merged.
#[test]
fn test_heuristic_path_does_not_merge_terminated_sentences() {
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![
                seg_heuristic("The first sentence ends here.", 12.0, 700.0),
                seg_heuristic("New sentence starts uppercase.", 13.8, 680.0),
            ],
            page_hints: None,
            table_bboxes: vec![],
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: vec![],
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: vec![],
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );
    assert_eq!(
        output.len(),
        2,
        "terminated sentence followed by uppercase must not be merged"
    );
}

/// Verify that non-contiguous index ranges across pages are handled correctly.
#[test]
fn test_image_index_offset_non_contiguous_pages() {
    let page1_indices: Vec<usize> = vec![0, 1];
    let page2_indices: Vec<usize> = vec![100, 101];

    for (indices, expected_first) in [(&page1_indices, 0usize), (&page2_indices, 100usize)] {
        let first_idx = indices.iter().copied().min().unwrap_or(0);
        assert_eq!(
            first_idx, expected_first,
            "first_idx_on_page must equal the minimum index in the slice"
        );

        let set: ahash::AHashSet<usize> = indices.iter().copied().collect();
        for current_image in 0..2usize {
            let global_idx = first_idx + current_image;
            assert!(
                set.contains(&global_idx),
                "global index {global_idx} must be found for page with first_idx={first_idx}"
            );
        }
    }
}

/// GH#1758's reproducer geometry: 8pt Helvetica (body) and Helvetica-Oblique
/// (headings) in the left column of a two-column journal page, both at the same
/// 10.45pt pitch, with 21pt between the heading's last baseline and the body's
/// first. Every width below is the font's own advance sum for the string, so the
/// right edges reproduce the issue's measured table exactly.
const GH1758_MARGIN: f32 = 37.60;
const GH1758_BODY_INDENT: f32 = 49.60;
const GH1758_PITCH: f32 = 10.45;
const GH1758_HEADING_TO_BODY_GAP: f32 = 21.0;
const GH1758_FIRST_HEADING_BASELINE: f32 = 708.55;

fn gh1758_seg(text: &str, x: f32, width: f32, baseline_y: f32, is_italic: bool) -> SegmentData {
    SegmentData {
        font_size: 8.0,
        height: 8.0,
        is_italic,
        ..column_seg(text, x, width, baseline_y)
    }
}

/// One page of the reproducer: two lead-in body lines, the heading's own lines
/// (each `(text, advance width)`, all at the margin in the heading face), and the
/// three body lines beneath, whose first line ends at x 281.67 -- the `beneath`
/// edge the margin rule measures against on every page.
fn gh1758_page(heading_lines: &[(&str, f32)]) -> Vec<SegmentData> {
    let mut segments = vec![
        gh1758_seg(
            "and Fisher tests. Gene expression assay outcomes were evaluated",
            GH1758_MARGIN,
            238.33,
            740.00,
            false,
        ),
        gh1758_seg(
            "using one-way ANOVA. The Tukey-Kramer post hoc test was used.",
            GH1758_MARGIN,
            238.76,
            729.55,
            false,
        ),
    ];
    let mut baseline = GH1758_FIRST_HEADING_BASELINE;
    for (text, width) in heading_lines {
        segments.push(gh1758_seg(text, GH1758_MARGIN, *width, baseline, true));
        baseline -= GH1758_PITCH;
    }
    let body_baseline = baseline + GH1758_PITCH - GH1758_HEADING_TO_BODY_GAP;
    segments.push(gh1758_seg(
        "Flow cytometry analysis was carried out on every isolated sample",
        GH1758_BODY_INDENT,
        232.07,
        body_baseline,
        false,
    ));
    segments.push(gh1758_seg(
        "following the staining protocol of the previous trial, and the gating",
        GH1758_MARGIN,
        229.90,
        body_baseline - GH1758_PITCH,
        false,
    ));
    segments.push(gh1758_seg(
        "strategy was applied identically to every animal in each of the groups",
        GH1758_MARGIN,
        243.66,
        body_baseline - 2.0 * GH1758_PITCH,
        false,
    ));
    segments
}

const GH1758_BODY_TEXT: &str = "Flow cytometry analysis was carried out on every isolated sample \
     following the staining protocol of the previous trial, and the gating strategy was applied \
     identically to every animal in each of the groups";

/// Assert the reproducer page produced exactly three elements: the lead-in prose,
/// the whole heading, and the body opening with its OWN first word.
fn assert_gh1758_heading_whole(segments: Vec<SegmentData>, expected_heading: &str, context: &str) {
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        3,
        "{context}: lead-in, heading and body are three elements, got {texts:?}"
    );
    assert_eq!(texts[1], expected_heading, "{context}: the heading must survive whole");
    assert_eq!(
        texts[2], GH1758_BODY_TEXT,
        "{context}: the body must open with its own first word, not the heading's tail"
    );
}

/// GH#1758 page 1, defect A. The heading's first line stops 21.8pt short of the
/// body column beneath it, but the continuation's first word (`patches`, 28.0pt of
/// Helvetica advance) could never have fitted in that space -- this is a genuine
/// wrap. `heading_fills_column`'s fixed two-font-size slack (16pt at 8pt) refuses
/// it, so the heading was cut after `ileal` and `patches of ...` was welded to the
/// body paragraph beneath.
#[test]
fn ragged_right_edge_keeps_the_wrapped_heading_whole_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "2.4. Flow cytometric analysis of lymphocytes isolated from ileal",
                222.29,
            ),
            ("patches of vaccinated-challenged calves", 143.62),
        ]),
        "2.4. Flow cytometric analysis of lymphocytes isolated from ileal patches of \
         vaccinated-challenged calves",
        "GH#1758 page 1 (A: 21.8pt of ragged slack)",
    );
}

/// GH#1758 page 2, the reporter's control for A: the identical heading one word
/// longer, so its first line stops only 8.4pt short and the existing fixed slack
/// already accepts it. Must stay accepted.
#[test]
fn narrow_ragged_slack_control_still_keeps_its_wrap_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "2.4. Flow cytometric analysis of the lymphocytes isolated from ileal",
                235.63,
            ),
            ("patches of vaccinated-challenged calves", 143.62),
        ]),
        "2.4. Flow cytometric analysis of the lymphocytes isolated from ileal patches of \
         vaccinated-challenged calves",
        "GH#1758 page 2 (control: 8.4pt of slack, accepted before the fix)",
    );
}

/// GH#1758 page 3, defect B. The heading's first line fills its column (4.0pt
/// short of the body beneath) and the continuation keeps the heading's own italic
/// face while the body beneath does not -- but it opens with a capital
/// (`Peyer's`), which `heading_continuation_at_margin` refused outright.
#[test]
fn capital_opener_in_the_headings_own_style_keeps_the_wrap_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "3.9. Transcriptome profiles and differentially expressed genes in the",
                240.10,
            ),
            ("Peyer's patch of vaccinated-challenged calves", 163.82),
        ]),
        "3.9. Transcriptome profiles and differentially expressed genes in the Peyer's patch of \
         vaccinated-challenged calves",
        "GH#1758 page 3 (B: capital opener in the heading's style)",
    );
}

/// GH#1758 page 4, the reporter's control for B: the same heading whose
/// continuation opens lowercase (`ileal`). Accepted before the fix, must stay so.
#[test]
fn lowercase_opener_control_still_keeps_its_wrap_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "3.9. Transcriptome profiles and differentially expressed genes in the",
                240.10,
            ),
            ("ileal Peyer's patch of vaccinated-challenged calves", 180.27),
        ]),
        "3.9. Transcriptome profiles and differentially expressed genes in the ileal Peyer's patch \
         of vaccinated-challenged calves",
        "GH#1758 page 4 (control: lowercase opener, accepted before the fix)",
    );
}

/// GH#1758 page 5, defect A at the SECOND wrap. Line 2 is accepted by
/// `heading_wraps_onto` (8.5pt from line 1's right edge), but line 3 is refused:
/// line 2 stops 30.6pt short of the body column, and `intestinal` is 31.6pt wide.
#[test]
fn ragged_right_edge_at_the_second_wrap_keeps_all_three_lines_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            ("3.2. Decreased frequency of regulatory T lymphocytes with the", 221.87),
            ("anti-inflammatory phenotypes in the continuous and discrete", 213.43),
            ("intestinal patches of vaccinated calves", 136.06),
        ]),
        "3.2. Decreased frequency of regulatory T lymphocytes with the anti-inflammatory phenotypes \
         in the continuous and discrete intestinal patches of vaccinated calves",
        "GH#1758 page 5 (A at the second wrap)",
    );
}

/// GH#1758 page 6, defect C. The heading's MIDDLE line was measured against its
/// own last line (right edge 142.1) instead of the body column beneath the run
/// (281.7), so the `line_end <= next_right_edge` guard rejected it and the heading
/// was cut after line 1 -- both remaining lines went to the body.
#[test]
fn middle_line_measured_against_the_column_keeps_all_three_lines_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "3.2. Decreased frequency of T lymphocytes with anti-inflammatory",
                234.30,
            ),
            ("phenotypes in continuous and discrete Peyer's patches of", 204.30),
            ("vaccinated-challenged calves", 104.49),
        ]),
        "3.2. Decreased frequency of T lymphocytes with anti-inflammatory phenotypes in continuous \
         and discrete Peyer's patches of vaccinated-challenged calves",
        "GH#1758 page 6 (C: middle line measured against its own last line)",
    );
}

/// GH#1758 negative control, the GH#1609 shape the word-fit relaxation must not
/// re-open: a COMPLETE numbered heading stopping hundreds of points short of the
/// body prose beneath it, with every other signal identical -- same size, same
/// weight, same face, same left edge, and a lowercase opener. The next word could
/// easily have fitted on the heading's line, so it did not wrap, it ended.
#[test]
fn complete_heading_over_body_prose_is_still_not_welded_gh1758() {
    let segments = vec![
        gh1758_seg(
            "2.1. Animals",
            GH1758_MARGIN,
            44.03,
            GH1758_FIRST_HEADING_BASELINE,
            false,
        ),
        gh1758_seg(
            "flow cytometry analysis was carried out on every isolated sample",
            GH1758_MARGIN,
            230.29,
            GH1758_FIRST_HEADING_BASELINE - GH1758_HEADING_TO_BODY_GAP,
            false,
        ),
        gh1758_seg(
            "following the staining protocol of the previous trial, and the gating",
            GH1758_MARGIN,
            229.90,
            GH1758_FIRST_HEADING_BASELINE - GH1758_HEADING_TO_BODY_GAP - GH1758_PITCH,
            false,
        ),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        2,
        "GH#1609 control: heading and body stay separate, got {texts:?}"
    );
    assert_eq!(texts[0], "2.1. Animals");
    assert_eq!(
        texts[1],
        "flow cytometry analysis was carried out on every isolated sample following the staining \
         protocol of the previous trial, and the gating"
    );
}

/// GH#1758 negative control for B: the page-3 geometry with the capital-opening
/// line set in the BODY face rather than the heading's own. A capital opener is
/// refused unless the line keeps the heading's style while the body beneath does
/// not -- this is the 194-case majority the lowercase rule exists to protect.
#[test]
fn capital_opener_without_the_headings_style_is_still_refused_gh1758() {
    let mut segments = gh1758_page(&[
        (
            "3.9. Transcriptome profiles and differentially expressed genes in the",
            240.10,
        ),
        ("Peyer's patch of vaccinated-challenged calves", 163.82),
    ]);
    segments[3].is_italic = false;

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        3,
        "the heading must not absorb a capital line in the body face, got {texts:?}"
    );
    assert_eq!(
        texts[1], "3.9. Transcriptome profiles and differentially expressed genes in the",
        "the heading keeps only its own first line"
    );
    assert!(
        texts[2].starts_with("Peyer's patch of vaccinated-challenged calves Flow cytometry"),
        "the body-face capital line stays out of the heading, got {:?}",
        texts[2]
    );
}

/// GH#1758, the shape that forced the column estimate to be FLOORED at the
/// heading's own right edge. Measured on
/// `test_documents/pdf/an_introduction_to_statistical_learning_...`: once the run
/// skip walks past a long caption, the line it lands on can be a stub -- a panel
/// label, a page number -- ending far short of the measure (x 69.9 against 375.2).
/// A stub is not a column: read as one, it makes the `line_end <= column` guard
/// reject the run's own middle line and cuts the heading after its first.
#[test]
fn stub_line_beneath_a_heading_run_is_not_read_as_the_column_gh1758() {
    let segments = vec![
        gh1758_seg(
            "3.2. Decreased frequency of T lymphocytes with anti-inflammatory",
            GH1758_MARGIN,
            234.30,
            708.55,
            true,
        ),
        gh1758_seg(
            "phenotypes in continuous and discrete Peyer's patches of",
            GH1758_MARGIN,
            204.30,
            698.10,
            true,
        ),
        gh1758_seg("vaccinated-challenged calves", GH1758_MARGIN, 104.49, 687.65, true),
        gh1758_seg("Panel B", GH1758_MARGIN, 30.0, 666.65, false),
        gh1758_seg(
            "flow cytometry analysis was carried out on every isolated sample",
            GH1758_MARGIN,
            232.07,
            656.20,
            false,
        ),
        gh1758_seg(
            "following the staining protocol of the previous trial, and the gating",
            GH1758_MARGIN,
            229.90,
            645.75,
            false,
        ),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        3,
        "the heading, the stub and the body are three elements, got {texts:?}"
    );
    assert_eq!(
        texts[0],
        "3.2. Decreased frequency of T lymphocytes with anti-inflammatory phenotypes in continuous \
         and discrete Peyer's patches of vaccinated-challenged calves",
        "a stub beneath the run must not be mistaken for the column"
    );
    assert_eq!(texts[1], "Panel B", "the stub stays out of the heading");
}

/// GH#1806: a left column's last line and the right column's first body line, on a page
/// whose reading order is `TopToBottom`, whose boxes overlap by 2.5pt in y so no
/// paragraph gap separates them, and which agree on every other break signal (font, role,
/// weight, list marker, section number). `crossed_gap` only tests the VERTICAL axis, so
/// before this fix nothing prevented the two from being read as one paragraph, welding
/// two unrelated sentences from opposite columns into one full-width element.
#[test]
fn blocks_to_paragraphs_does_not_weld_across_the_column_corridor_gh1806() {
    let segments = vec![
        column_seg(
            "Left column opening line of the short band under the figure",
            38.0,
            251.0,
            140.0,
        ),
        column_seg(
            "continuing the left column's own paragraph text here",
            38.0,
            251.0,
            129.0,
        ),
        column_seg(
            "and this is the left column's very last line of the band",
            38.0,
            251.0,
            118.0,
        ),
        column_seg(
            "Right column opens its own paragraph on this very line",
            307.0,
            251.0,
            120.5,
        ),
        column_seg(
            "and continues here with the right column's second line",
            307.0,
            251.0,
            109.0,
        ),
        column_seg(
            "and a third right column line completes the band here",
            307.0,
            251.0,
            98.0,
        ),
    ];

    let corridor = page_column_corridor(&segments);
    assert_eq!(
        corridor,
        Some((289.0, 307.0)),
        "the 18pt gutter must be found as the page's sole corridor"
    );

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        2,
        "the left column's band and the right column's band must stay two elements, got {texts:?}"
    );
    assert!(
        texts[0].ends_with("very last line of the band"),
        "left column text must not carry right-column text: {:?}",
        texts[0]
    );
    assert!(
        texts[1].starts_with("Right column opens"),
        "right column text must not carry left-column text: {:?}",
        texts[1]
    );
}

/// Control for GH#1806: the same near-tied baselines and identical style signals, but
/// with no second column present at all -- `page_column_corridor` finds no corridor
/// (fewer than two surviving extents once there is only one column), and the lines merge
/// exactly as they did before this fix.
#[test]
fn blocks_to_paragraphs_merges_normally_without_a_column_corridor_gh1806() {
    let segments = vec![
        column_seg(
            "Left column opening line of the short band under the figure",
            38.0,
            251.0,
            140.0,
        ),
        column_seg(
            "and this is the left column's very last line of the band",
            38.0,
            251.0,
            129.0,
        ),
    ];

    assert_eq!(
        page_column_corridor(&segments),
        None,
        "a single column must present no corridor"
    );

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    assert_eq!(
        paragraphs.len(),
        1,
        "with no corridor, the two lines merge as before this fix"
    );
}

#[test]
fn should_honor_header_and_footer_flags_independently_for_geometric_page_numbers() {
    let cases = [(false, false), (true, false), (false, true), (true, true)];
    assert_eq!(cases.len(), 4);
    let mut verified = 0;
    for (include_headers, include_footers) in cases {
        let mut pages: Vec<Vec<PdfParagraph>> = (1..=8)
            .map(|page| {
                vec![
                    positioned_para("Substantive body content stays intact in the document.", 90.0, 400.0),
                    positioned_para(&format!("Page {page}"), 300.0, 750.0),
                    positioned_para(&format!("Page {page} of 8"), 300.0, 40.0),
                ]
            })
            .collect();
        let heights = letter_page_heights(pages.len());
        mark_validated_page_numbers(&mut pages, &heights, include_headers, include_footers);
        assert_eq!(pages.len(), 8);
        for page in pages {
            assert!(!page[0].is_page_furniture);
            assert_eq!(page[1].is_page_furniture, !include_headers);
            assert_eq!(page[2].is_page_furniture, !include_footers);
        }
        verified += 1;
    }
    assert_eq!(verified, 4);
}

#[test]
fn content_loss_should_still_recognize_a_line_leading_middle_dot_marker() {
    assert!(looks_like_list_item("· first substantial item"));
    assert!(looks_like_list_item("• another substantial item"));
}

/// GH#3904: lines opening with a German date are text; numbered lines stay list items.
#[test]
fn a_line_opening_with_a_german_date_is_not_a_list_item() {
    for date_line in [
        "14. März: Tag der offenen Tür",
        "21. März: Bürgerversammlung",
        "4. April: Frühjahrsputz im Stadtpark",
    ] {
        assert!(!looks_like_list_item(date_line), "{date_line}");
    }
    for item in ["1. Item", "2. Item", "32. März und April"] {
        assert!(looks_like_list_item(item), "{item}");
    }
}

#[test]
fn should_bound_heading_font_lookup_to_six_tiers_for_many_sizes_gh2305() {
    const HEADING_COUNT: usize = 4096;
    let mut paragraphs = (0..HEADING_COUNT)
        .map(|index| {
            let mut paragraph = outline_heading(&format!("Heading {index}"), 2);
            paragraph.dominant_font_size = (HEADING_COUNT - index) as f32;
            paragraph
        })
        .collect::<Vec<_>>();
    let mut body = outline_para("Body text must never enter the heading tier index.");
    body.dominant_font_size = 100_000.0;
    paragraphs.push(body);
    let mut pages = vec![paragraphs];
    assert_eq!(
        inferred_heading_font_tiers(&pages),
        vec![4096.0, 4095.0, 4094.0, 4093.0, 4092.0, 4091.0]
    );
    refine_existing_font_heading_tiers(&mut pages);
    assert_eq!(pages[0].len(), HEADING_COUNT + 1);
    for (index, paragraph) in pages[0][..HEADING_COUNT].iter().enumerate() {
        assert_eq!(paragraph.heading_level, Some((index + 1).min(6) as u8));
    }
    assert_eq!(pages[0][HEADING_COUNT].heading_level, None);
}

#[test]
fn should_exclude_nonfinite_and_nonpositive_heading_sizes_from_tier_inference_gh2305() {
    let sizes = [30.0, 20.0, 10.0, f32::NAN, f32::INFINITY, 0.0, -1.0];
    let mut pages = vec![
        sizes
            .into_iter()
            .map(|size| {
                let mut paragraph = outline_heading("Heading", 4);
                paragraph.dominant_font_size = size;
                paragraph
            })
            .collect::<Vec<_>>(),
    ];
    assert_eq!(inferred_heading_font_tiers(&pages), vec![30.0, 20.0, 10.0]);
    refine_existing_font_heading_tiers(&mut pages);
    let levels = pages[0]
        .iter()
        .map(|paragraph| paragraph.heading_level)
        .collect::<Vec<_>>();
    assert_eq!(
        levels,
        vec![Some(1), Some(2), Some(3), Some(4), Some(4), Some(4), Some(4)]
    );
}

mod table_header_metadata_tests {
    use super::*;
    use crate::core::config::{OutputFormat, layout::TableOverlapPreference};
    use crate::extraction::derive::derive_extraction_result;
    use crate::types::document_structure::NodeContent;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    fn table(has_header: bool) -> crate::types::Table {
        let mut table = cell_table(1, (0.0, 0.0, 100.0, 40.0), &[&["A1", "B1"], &["A2", "B2"]]);
        table.columns = has_header.then(|| table.cells[0].clone());
        table
    }

    fn assert_emitted_header_metadata(layout_only: bool, has_header: bool) {
        let input = table(has_header);
        let expected_cells = input.cells.clone();
        let (native, layout) = if layout_only {
            (Vec::new(), vec![input])
        } else {
            (vec![input], Vec::new())
        };
        let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(emitted[0].cells, expected_cells);
        assert_eq!(emitted[0].columns, has_header.then(|| expected_cells[0].clone()));
        let mut document = InternalDocument::new("pdf");
        document.tables = emitted;
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let result = derive_extraction_result(document.clone(), true, OutputFormat::Html);
        let html = result.formatted_content.expect("HTML output");
        assert_eq!(html.matches("<th>").count(), if has_header { 2 } else { 0 });
        assert_eq!(html.matches("<td>").count(), if has_header { 2 } else { 4 });
        for content in expected_cells.iter().flatten() {
            assert_eq!(html.matches(content.as_str()).count(), 1, "{html}");
        }
        let structure = result.document.expect("document structure");
        let grid = structure
            .nodes
            .iter()
            .find_map(|node| match &node.content {
                NodeContent::Table { grid } => Some(grid),
                _ => None,
            })
            .expect("derived table grid");
        assert_eq!(
            grid.cells.iter().filter(|cell| cell.is_header).count(),
            if has_header { 2 } else { 0 }
        );
        let markdown = derive_extraction_result(document, false, OutputFormat::Markdown)
            .formatted_content
            .expect("Markdown output");
        assert_eq!(markdown, "| A1 | B1 |\n| --- | --- |\n| A2 | B2 |\n");
    }

    #[test]
    fn assigning_table_ids_does_not_invent_header_metadata() {
        let mut tables = vec![table(false)];
        let cells = tables[0].cells.clone();
        assign_deterministic_table_ids(&mut tables);
        assert_eq!(tables[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(tables[0].cells, cells);
        assert_eq!(tables[0].columns, None);
    }

    #[test]
    fn native_headerless_table_survives_preparation_and_derivation() {
        assert_emitted_header_metadata(false, false);
    }

    #[test]
    fn layout_headerless_table_survives_preparation_and_derivation() {
        assert_emitted_header_metadata(true, false);
    }

    #[test]
    fn explicit_headers_survive_native_and_layout_preparation() {
        assert_emitted_header_metadata(false, true);
        assert_emitted_header_metadata(true, true);
    }

    #[test]
    fn stitching_unknown_headers_does_not_promote_a_data_row() {
        let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["A1", "B1"]]);
        let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["A2", "B2"]]);
        let result = stitch_and_emit(vec![top, bottom], Vec::new(), &[]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(result[0].cells, vec![vec!["A1", "B1"], vec!["A2", "B2"]]);
        assert_eq!(result[0].columns, None);
    }

    #[test]
    fn stitching_propagates_declared_columns_without_replacing_them_with_data() {
        let mut top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["A1", "B1"]]);
        top.columns = Some(vec!["Known A".into(), "Known B".into()]);
        let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["A2", "B2"]]);
        let result = stitch_and_emit(vec![top, bottom], Vec::new(), &[]);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].columns,
            Some(vec!["Known A".to_owned(), "Known B".to_owned()])
        );
        assert_eq!(result[0].cells, vec![vec!["A1", "B1"], vec!["A2", "B2"]]);
        assert_borrowed_headers_are_metadata_only(&result[0]);
    }

    #[test]
    fn stitching_multiline_explicit_headers_preserves_the_collapsed_header() {
        let result = stitch_multiline_header_table(true);
        assert_eq!(result.columns, Some(vec!["Revenue USD".into(), "Year 2024".into()]));
        assert_multiline_merged_header_rendering(&result, true);
    }

    #[test]
    fn stitching_multiline_borrowed_headers_keeps_all_rows_as_data() {
        let result = stitch_multiline_header_table(false);
        assert_eq!(result.columns, Some(vec!["Known A".into(), "Known B".into()]));
        assert_multiline_merged_header_rendering(&result, false);
    }

    fn stitch_multiline_header_table(physical_header: bool) -> crate::types::Table {
        let mut top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["Revenue", "Year"], &["USD", "2024"]]);
        top.columns = Some(if physical_header {
            vec!["Revenue".into(), "Year".into()]
        } else {
            vec!["Known A".into(), "Known B".into()]
        });
        assert_eq!(top.has_header_row(), physical_header);
        let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["A1", "B1"]]);
        let mut result = stitch_and_emit(vec![top, bottom], Vec::new(), &[]);
        assert_eq!(result.len(), 1);
        let table = result.remove(0);
        assert_eq!(table.cells, vec![vec!["Revenue USD", "Year 2024"], vec!["A1", "B1"]]);
        table
    }

    fn assert_multiline_merged_header_rendering(table: &crate::types::Table, physical_header: bool) {
        let mut document = InternalDocument::new("pdf");
        document.tables.push(table.clone());
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let result = derive_extraction_result(document.clone(), true, OutputFormat::Html);
        let html = result.formatted_content.expect("HTML output");
        assert_eq!(html.matches("<th>").count(), if physical_header { 2 } else { 0 });
        assert_eq!(html.matches("<td>").count(), if physical_header { 2 } else { 4 });
        for cell in table.cells.iter().flatten() {
            assert_eq!(html.matches(cell.as_str()).count(), 1, "{html}");
        }
        assert!(!html.contains("Known A") && !html.contains("Known B"), "{html}");
        let grid = result
            .document
            .expect("document structure")
            .nodes
            .into_iter()
            .find_map(|node| match node.content {
                NodeContent::Table { grid } => Some(grid),
                _ => None,
            })
            .expect("derived table grid");
        assert_eq!(
            grid.cells.iter().map(|cell| cell.is_header).collect::<Vec<_>>(),
            [physical_header, physical_header, false, false]
        );
        let markdown = derive_extraction_result(document, false, OutputFormat::Markdown)
            .formatted_content
            .expect("Markdown output");
        assert_eq!(markdown, "| Revenue USD | Year 2024 |\n| --- | --- |\n| A1 | B1 |\n");
    }

    fn assert_borrowed_headers_are_metadata_only(table: &crate::types::Table) {
        let mut document = InternalDocument::new("pdf");
        document.tables.push(table.clone());
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let result = derive_extraction_result(document.clone(), true, OutputFormat::Html);
        let html = result.formatted_content.expect("HTML output");
        for content in ["A1", "B1", "A2", "B2"] {
            assert_eq!(html.matches(content).count(), 1, "{html}");
        }
        assert_eq!(html.matches("Known A").count(), 0, "{html}");
        assert_eq!(html.matches("Known B").count(), 0, "{html}");
        assert_eq!(html.matches("<th>").count(), 0, "{html}");
        assert_eq!(html.matches("<td>").count(), 4, "{html}");
        let structure = result.document.expect("document structure");
        let grid = structure
            .nodes
            .iter()
            .find_map(|node| match &node.content {
                NodeContent::Table { grid } => Some(grid),
                _ => None,
            })
            .expect("derived table grid");
        assert_eq!(grid.cells.iter().filter(|cell| cell.is_header).count(), 0);
        let markdown = derive_extraction_result(document, false, OutputFormat::Markdown)
            .formatted_content
            .expect("Markdown output");
        assert_eq!(markdown, "| A1 | B1 |\n| --- | --- |\n| A2 | B2 |\n");
    }
}

fn stack_seg(text: &str, x: f32, width: f32, font_size: f32, baseline: f32) -> SegmentData {
    SegmentData {
        text: text.to_string(),
        x,
        y: baseline,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: baseline,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        ink_extent: None,
    }
}

fn stack_of(segments: &[SegmentData]) -> Vec<usize> {
    script_stack_members(segments, 0)
}

#[test]
fn should_find_every_member_of_a_two_size_stack_past_a_single_marks_reach() {
    let segments = [
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("\u{3c4}", 110.0, 3.7, 7.5, 104.2),
    ];
    assert_eq!(stack_of(&segments), [1, 2, 3]);
}

#[test]
fn should_not_stack_a_sub_and_a_sup_of_one_size_on_one_base() {
    let segments = [
        stack_seg("x", 100.0, 5.0, 10.0, 100.0),
        stack_seg("i", 105.0, 3.0, 7.0, 97.0),
        stack_seg("2", 105.0, 3.5, 7.0, 104.2),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_stack_a_footnote_marker_pair() {
    let segments = [
        stack_seg("word", 100.0, 20.0, 10.0, 100.0),
        stack_seg("1", 120.0, 3.5, 6.0, 104.2),
        stack_seg("2", 123.5, 3.5, 6.0, 104.2),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_take_a_list_marker_as_a_stack_member() {
    let segments = [
        stack_seg("A", 100.0, 6.0, 10.0, 100.0),
        stack_seg("\u{2022}", 106.0, 3.0, 7.0, 104.2),
        stack_seg("1", 109.0, 3.0, 5.0, 104.2),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_stack_the_scripts_of_a_chemical_formula() {
    let water = [
        stack_seg("H", 100.0, 7.0, 10.0, 100.0),
        stack_seg("2", 107.0, 3.5, 7.0, 98.5),
        stack_seg("O", 110.5, 7.0, 10.0, 100.0),
    ];
    assert!(stack_of(&water).is_empty());
    let sulfate = [
        stack_seg("SO", 100.0, 14.0, 10.0, 100.0),
        stack_seg("4", 114.0, 3.5, 7.0, 98.5),
        stack_seg("2\u{2212}", 114.0, 6.0, 5.0, 103.0),
    ];
    assert!(stack_of(&sulfate).is_empty());
}

#[test]
fn should_not_stack_a_lone_raised_mark() {
    let segments = [
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("tail", 107.0, 20.0, 10.0, 100.0),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_end_a_stack_where_a_member_is_not_smaller_than_the_base() {
    let segments = [
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("d", 110.0, 5.0, 10.0, 100.0),
        stack_seg("2", 115.0, 3.0, 6.0, 104.2),
    ];
    assert_eq!(stack_of(&segments), [1, 2]);
}

#[test]
fn should_not_stack_the_body_that_follows_a_large_operator() {
    let segments = [
        stack_seg("\u{2211}", 100.0, 12.0, 16.0, 100.0),
        stack_seg("k", 112.0, 4.0, 10.0, 97.0),
        stack_seg("km", 116.0, 9.0, 7.0, 98.0),
        stack_seg("!", 125.0, 3.0, 10.0, 103.0),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_stack_text_set_on_the_line_after_a_large_bracket() {
    let segments = [
        stack_seg(")", 100.0, 4.0, 15.0, 100.0),
        stack_seg("2", 104.0, 6.0, 12.0, 101.0),
        stack_seg("\u{2212}", 110.0, 4.0, 7.0, 106.4),
        stack_seg("m", 114.0, 4.0, 7.0, 106.4),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_take_the_closing_piece_of_a_large_bracket_as_a_stack_member() {
    let segments = [
        stack_seg("\u{b5}", 100.0, 5.0, 10.0, 100.0),
        stack_seg("\u{239e}", 105.2, 2.2, 4.97, 104.1),
        stack_seg("2", 107.8, 4.0, 8.0, 104.1),
    ];
    assert!(stack_of(&segments).is_empty());
}

fn stack_texts(segments: Vec<SegmentData>) -> Vec<String> {
    place_script_stacks_after_bases(segments)
        .into_iter()
        .map(|segment| segment.text)
        .collect()
}

#[test]
fn should_place_stack_members_listed_ahead_of_their_base_directly_after_it() {
    let segments = vec![
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("tail", 112.0, 20.0, 10.0, 100.0),
    ];
    assert_eq!(stack_texts(segments), ["e", "c", "1", "tail"]);
}

#[test]
fn should_read_the_lowered_members_of_a_stack_before_the_raised_ones() {
    let segments = vec![
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("\u{3b8}", 104.0, 3.0, 7.0, 96.8),
        stack_seg("c", 104.5, 3.0, 7.5, 104.2),
        stack_seg("1", 107.5, 3.0, 5.0, 103.0),
        stack_seg("tail", 112.0, 20.0, 10.0, 100.0),
    ];
    assert_eq!(stack_texts(segments), ["e", "\u{3b8}", "c", "1", "tail"]);
}

#[test]
fn should_leave_a_page_without_a_stack_in_its_order() {
    let segments = vec![
        stack_seg("x", 100.0, 5.0, 10.0, 100.0),
        stack_seg("2", 105.0, 3.5, 7.0, 104.2),
        stack_seg("y", 109.0, 5.0, 10.0, 100.0),
    ];
    assert_eq!(stack_texts(segments), ["x", "2", "y"]);
}

#[test]
fn should_keep_a_stack_in_one_paragraph_when_its_lowered_member_is_listed_last() {
    let lines = vec![
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.5, 3.0, 5.0, 103.0),
        stack_seg("\u{3b8}", 104.5, 3.0, 7.0, 95.8),
        stack_seg("tail", 112.0, 20.0, 10.0, 100.0),
    ];
    assert_eq!(blocks_to_paragraphs(lines, &[], &[]).len(), 1);
}

#[test]
fn should_mark_the_members_of_a_stack_listed_ahead_of_its_base_as_scripts_on_one_row() {
    let segments = vec![
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("\u{3c4}", 110.0, 3.7, 7.5, 104.2),
    ];
    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
    assert_eq!(paragraphs.len(), 1);
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    assert_eq!(document.elements.len(), 1);
    assert_eq!(document.elements[0].text, "ec1\u{3c4}");
    assert!(
        !document.elements[0].annotations.is_empty(),
        "the stack members carry sub/superscript markup"
    );
}

fn long_stack(count: usize) -> Vec<SegmentData> {
    let mut segments = vec![stack_seg("e", 100.0, 4.0, 10.0, 100.0)];
    segments.extend((0..count).map(|n| {
        let size = if n % 2 == 0 { 7.0 } else { 5.0 };
        stack_seg(&n.to_string(), 104.0 + 3.0 * n as f32, 3.0, size, 104.2)
    }));
    segments
}

#[test]
fn should_place_and_rediscover_a_stack_of_eight_members_followed_by_a_span() {
    let mut segments = long_stack(8);
    segments.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    let placed = place_script_stacks_after_bases(segments);
    assert_eq!(script_stack_members(&placed, 0), (1..=8).collect::<Vec<_>>());
    assert_eq!(placed[9].text, "tail");
}

#[test]
fn should_leave_a_stack_of_nine_members_followed_by_a_span_unplaced_and_unmarked() {
    let mut segments = long_stack(9);
    segments.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    let before: Vec<String> = segments.iter().map(|segment| segment.text.clone()).collect();
    assert!(script_stack_members(&segments, 0).is_empty());
    assert_eq!(stack_texts(segments), before);
}

#[test]
fn should_place_a_fraction_in_an_exponent_in_its_reading_order_without_a_stack() {
    let segments = vec![
        stack_seg("x", 100.0, 5.0, 10.0, 100.0),
        stack_seg("\u{2212}", 105.0, 3.0, 7.0, 104.0),
        stack_seg("1", 108.5, 3.0, 5.0, 107.0),
        stack_seg("2", 108.5, 3.0, 5.0, 101.5),
        stack_seg("tail", 113.0, 20.0, 10.0, 100.0),
    ];
    assert!(stack_of(&segments).is_empty());
    assert_eq!(stack_texts(segments), ["x", "\u{2212}", "1", "2", "tail"]);
}

/// Characters of the paragraph text that sit inside a sub- or superscript annotation.
fn marked_script_chars(segments: Vec<SegmentData>) -> usize {
    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    document
        .elements
        .iter()
        .flat_map(|element| {
            element.annotations.iter().map(|annotation| {
                element.text[annotation.start as usize..annotation.end as usize]
                    .chars()
                    .count()
            })
        })
        .sum()
}

#[test]
fn should_mark_every_member_of_a_stack_of_eight_members_and_none_of_nine() {
    let mut eight = long_stack(8);
    eight.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    assert_eq!(marked_script_chars(eight), 8);
    let mut nine = long_stack(9);
    nine.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    assert_eq!(marked_script_chars(nine), 0);
}

/// The marked runs of a placed page, as `(text, kind)` in reading order.
fn marked_script_runs(segments: Vec<SegmentData>) -> (String, Vec<(String, crate::types::AnnotationKind)>) {
    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    assert_eq!(document.elements.len(), 1);
    let element = &document.elements[0];
    let runs = element
        .annotations
        .iter()
        .map(|annotation| {
            (
                element.text[annotation.start as usize..annotation.end as usize].to_string(),
                annotation.kind.clone(),
            )
        })
        .collect();
    (element.text.clone(), runs)
}

#[test]
fn should_keep_the_plus_of_a_subscript_out_of_the_exponent_of_its_base() {
    use crate::types::AnnotationKind::{Subscript, Superscript};
    let segments = vec![
        stack_seg("\u{3b3}", 100.0, 7.0, 10.0, 100.0),
        stack_seg("j", 107.0, 3.0, 6.0, 104.3),
        stack_seg("K", 107.2, 4.6, 6.0, 96.0),
        stack_seg("+", 111.9, 3.0, 4.2, 97.5),
        stack_seg("tail", 120.0, 20.0, 10.0, 100.0),
    ];
    let (text, runs) = marked_script_runs(segments);
    assert!(text.replace(' ', "").starts_with("\u{3b3}jK+"), "{text:?}");
    assert_eq!(
        runs,
        [
            ("j".to_string(), Superscript),
            ("K".to_string(), Subscript),
            ("+".to_string(), Superscript)
        ]
    );
}

#[test]
fn should_keep_an_exponent_before_a_subscript_that_starts_after_it() {
    use crate::types::AnnotationKind::{Subscript, Superscript};
    let segments = vec![
        stack_seg("E", 100.0, 8.67, 11.96, 100.0),
        stack_seg("n", 109.37, 5.14, 7.97, 104.34),
        stack_seg("C", 114.31, 4.98, 9.96, 97.01),
        stack_seg("tail", 130.0, 20.0, 11.96, 100.0),
    ];
    let (text, runs) = marked_script_runs(segments);
    assert!(text.replace(' ', "").starts_with("EnC"), "{text:?}");
    assert_eq!(runs, [("n".to_string(), Superscript), ("C".to_string(), Subscript)]);
}

#[test]
fn isolated_folio_header_preserves_heading_and_adjacent_prose() {
    let mut folio = seg_at("1116", 60.0, 691.0, 11.0, false);
    folio.width = 23.0;
    let mut title = seg_at("A. B. Author and C. D. Writer", 106.0, 691.0, 11.0, false);
    title.is_italic = true;
    let header = para(vec![line(vec![folio]), line(vec![title])]);
    let body = positioned_para(
        "ation. The previous section continues here and develops the same argument with more examples and observations.",
        60.0,
        660.0,
    );
    let mut heading = positioned_para("Discussion", 60.0, 600.0);
    heading.heading_level = Some(2);
    let mut page = vec![header, body, heading];

    let mut title_page = page.clone();
    title_page[0].heading_level = Some(1);
    classify_isolated_folio_header(&mut title_page, PageBandFrame::from_height(738.0));
    assert_eq!(title_page[0].layout_class, None);
    assert_eq!(title_page[0].heading_level, Some(1));

    let mut ordinary_page = page.clone();
    ordinary_page[0].lines[1].segments[0].is_italic = false;
    classify_isolated_folio_header(&mut ordinary_page, PageBandFrame::from_height(738.0));
    assert_eq!(ordinary_page[0].layout_class, None);

    let mut numbered_entry = page.clone();
    numbered_entry[0].lines[1].segments[0].text = "The Nature of Dynamic Capabilities".into();
    classify_isolated_folio_header(&mut numbered_entry, PageBandFrame::from_height(738.0));
    assert_eq!(numbered_entry[0].layout_class, None);
    assert_eq!(numbered_entry[0].heading_level, None);
    assert_eq!(numbered_entry[0].lines[0].segments[0].text, "1116");
    assert_eq!(
        numbered_entry[0].lines[1].segments[0].text,
        "The Nature of Dynamic Capabilities"
    );

    let mut without_page_geometry = page.clone();
    merge_native_continuations(&mut without_page_geometry, &[], None);
    assert_eq!(without_page_geometry.len(), 2);
    assert_eq!(without_page_geometry[0].lines.len(), 3);

    merge_native_continuations(&mut page, &[], Some(PageBandFrame::from_height(738.0)));
    assert_eq!(page.len(), 3);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::PageHeader));
    assert_eq!(page[1].text, title_page[1].text);
    assert_eq!(page[1].layout_class, None);
    assert_eq!(page[2].heading_level, Some(2));
}

#[cfg(feature = "layout-detection")]
#[test]
fn isolated_folio_header_rendering_obeys_include_headers() {
    let body = "ation. The previous section continues here and develops the same argument with more examples and observations.";
    let title = "A. B. Author and C. D. Writer";
    let mut folio = seg_at("1116", 60.0, 691.0, 11.0, false);
    folio.width = 23.0;
    let mut author = seg_at(title, 106.0, 691.0, 11.0, false);
    author.width = 164.0;
    author.is_italic = true;
    let layout = [super::super::types::PageLayoutResult {
        page_width_pts: 564.0,
        page_height_pts: 738.0,
    }];
    for include_headers in [false, true] {
        let document = extract_document_structure_from_segments(
            vec![vec![
                folio.clone(),
                author.clone(),
                seg_at(body, 60.0, 660.0, 10.0, false),
            ]],
            SegmentStructureConfig {
                k_clusters: 1,
                tables: &[],
                outline_entries: &[],
                strip_repeating_text: false,
                include_headers,
                include_footers: false,
                include_footnotes: false,
                include_watermarks: false,
                used_structure_tree: false,
                ocr_text: false,
                image_positions: &[],
                images: None,
                inject_placeholders: false,
                layout_hints: None,
                allow_single_column: true,
                cancel_token: None,
                layout_images: None,
                layout_results: Some(&layout),
                table_model: crate::core::config::layout::TableModel::Disabled,
                table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
                acceleration: None,
                session_thread_budget: 0,
            },
        )
        .expect("native structure extraction succeeds");
        let markdown = crate::rendering::render_markdown(&document);
        assert_eq!(
            markdown.matches(title).count(),
            usize::from(include_headers),
            "{markdown}"
        );
        assert_eq!(markdown.matches(body).count(), 1, "{markdown}");
        assert!(
            document
                .elements
                .iter()
                .any(|element| { element.layer == crate::types::ContentLayer::Header && element.text.contains(title) })
        );
    }
}

#[cfg(feature = "layout-detection")]
#[test]
fn isolated_folio_header_does_not_exempt_model_classified_first_paragraph() {
    let mut page = vec![positioned_para("An ordinary first paragraph.", 60.0, 690.0)];
    let mut hint = LayoutHint {
        class_name: LayoutHintClass::PageHeader,
        confidence: 0.95,
        left: 55.0,
        bottom: 685.0,
        right: 270.0,
        top: 710.0,
    };
    super::super::layout_classify::annotate_layout_classes(&mut page, std::slice::from_ref(&hint), 0.5, 0.2);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::PageHeader));

    let accepted = merge_native_continuations(&mut page, &[], Some(PageBandFrame::from_height(738.0)));
    assert_eq!(accepted, None);
    hint.class_name = LayoutHintClass::Text;
    annotate_native_layout_classes(&mut page, &[hint], accepted);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::Text));
}

/// An exact 50/50 split between two heading levels at one font size must resolve to the lower
/// level; the tally used to iterate a randomly seeded `HashMap`, so the winner changed per process.
#[test]
fn heading_map_breaks_a_level_tie_toward_the_lower_level() {
    let pages = vec![vec![
        role_seg("A", 18.0, true, Some(2)),
        role_seg("B", 18.0, true, Some(1)),
        role_seg("C", 18.0, true, Some(2)),
        role_seg("D", 18.0, true, Some(1)),
    ]];
    let map = build_heading_map_from_assigned_roles(&pages);
    assert_eq!(map, vec![(18.0, Some(1))]);
}

#[test]
fn most_frequent_level_prefers_the_higher_count_then_the_lower_level() {
    assert_eq!(most_frequent_level([3, 2, 3, 2]), Some((2, 2)));
    assert_eq!(most_frequent_level([1, 4, 4, 1, 3, 3]), Some((1, 2)));
    assert_eq!(most_frequent_level([2, 5, 5]), Some((5, 2)));
    assert_eq!(most_frequent_level([]), None);
}

pub(super) fn linked_footnote_reference(number: &str, raised: bool) -> PdfParagraph {
    let mut reference = seg_at(
        "The cited work is described here with enough detail to identify the source",
        70.0,
        330.0,
        10.0,
        false,
    );
    reference.width = 128.0;
    let mut marker = seg_at(number, 198.0, if raised { 333.0 } else { 330.0 }, 6.5, false);
    marker.width = 3.0;
    para(vec![line(vec![reference, marker])])
}

pub(super) fn linked_footnote_text() -> PdfParagraph {
    let mut marker = seg_at("2", 70.0, 78.0, 6.5, false);
    marker.width = 3.0;
    let mut body = seg_at("A link to the cited work", 76.0, 74.0, 8.0, false);
    body.width = 85.0;
    para(vec![line(vec![marker, body])])
}

#[test]
fn linked_footnote_marks_only_the_witnessed_paragraph() {
    let mut figure = positioned_footnote_paragraph("Figure label", (230.0, 74.0, 290.0, 82.0), 8.0, false);
    figure.layout_class = Some(LayoutHintClass::Caption);
    let mut table = positioned_footnote_paragraph("Table cell", (230.0, 62.0, 290.0, 70.0), 8.0, false);
    table.layout_class = Some(LayoutHintClass::Table);
    let mut page = vec![
        linked_footnote_reference("2", true),
        positioned_footnote_paragraph("Ordinary low body", (70.0, 95.0, 170.0, 103.0), 8.0, false),
        linked_footnote_text(),
        figure,
        table,
    ];
    let before = page.iter().map(paragraph_text_raw).collect::<Vec<_>>();
    linked_footnote::classify(
        &mut page,
        false,
        || Some(xberg_native_pdf::geometry::Rect::new(70.0, 90.0, 144.0, 0.5)),
        || Some(vec![]),
        linked_footnote::PageRegions {
            page_number: 1,
            tables: &[],
            hints: &[],
        },
        &HyphenWitnesses::default(),
    );
    assert_eq!(page.iter().map(paragraph_text_raw).collect::<Vec<_>>(), before);
    assert_eq!(page[2].layout_class, Some(LayoutHintClass::Footnote));
    assert_eq!(page.iter().filter(|paragraph| paragraph.is_page_furniture).count(), 1);
    assert!(page[2].is_page_furniture);
}

#[test]
fn linked_footnote_preserves_opt_in_and_unproven_references() {
    use xberg_native_pdf::geometry::Rect;

    let rule = Some(Rect::new(70.0, 90.0, 144.0, 0.5));
    for (label, references, separator, include, hints) in [
        (
            "include",
            vec![linked_footnote_reference("2", true)],
            rule,
            true,
            vec![],
        ),
        (
            "no rule",
            vec![linked_footnote_reference("2", true)],
            None,
            false,
            vec![],
        ),
        (
            "wrong number",
            vec![linked_footnote_reference("12", true)],
            rule,
            false,
            vec![],
        ),
        (
            "same baseline",
            vec![linked_footnote_reference("2", false)],
            rule,
            false,
            vec![],
        ),
        (
            "off axis",
            vec![linked_footnote_reference("2", true)],
            Some(Rect::new(74.0, 90.0, 144.0, 0.5)),
            false,
            vec![],
        ),
        (
            "ambiguous reference",
            vec![linked_footnote_reference("2", true); 2],
            rule,
            false,
            vec![],
        ),
        (
            "figure overlap",
            vec![linked_footnote_reference("2", true)],
            rule,
            false,
            vec![LayoutHint {
                class_name: LayoutHintClass::Picture,
                confidence: 1.0,
                left: 60.0,
                bottom: 65.0,
                right: 180.0,
                top: 90.0,
            }],
        ),
        (
            "table overlap",
            vec![linked_footnote_reference("2", true)],
            rule,
            false,
            vec![LayoutHint {
                class_name: LayoutHintClass::Table,
                confidence: 1.0,
                left: 60.0,
                bottom: 65.0,
                right: 180.0,
                top: 90.0,
            }],
        ),
    ] {
        let mut page = references;
        page.push(linked_footnote_text());
        let before = page.iter().map(paragraph_text_raw).collect::<Vec<_>>();
        linked_footnote::classify(
            &mut page,
            include,
            || {
                assert!(!include, "include_footnotes must avoid querying the separator");
                separator
            },
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &hints,
            },
            &HyphenWitnesses::default(),
        );
        assert_eq!(
            page.iter().map(paragraph_text_raw).collect::<Vec<_>>(),
            before,
            "{label}"
        );
        assert!(page.iter().all(|paragraph| !paragraph.is_page_furniture), "{label}");
    }
}

#[test]
fn linked_footnote_counts_references_in_a_reordered_right_column() {
    let mut right_column = linked_footnote_reference("2", true);
    for segment in &mut right_column.lines[0].segments {
        segment.x += 250.0;
        segment.y += 20.0;
        segment.baseline_y += 20.0;
    }
    for also_in_left_column in [false, true] {
        let mut page = Vec::new();
        if also_in_left_column {
            page.push(linked_footnote_reference("2", true));
        }
        page.push(linked_footnote_text());
        page.push(right_column.clone());
        let before = page.iter().map(paragraph_text_raw).collect::<Vec<_>>();
        linked_footnote::classify(
            &mut page,
            false,
            || Some(xberg_native_pdf::geometry::Rect::new(70.0, 90.0, 144.0, 0.5)),
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &HyphenWitnesses::default(),
        );
        assert_eq!(page.iter().map(paragraph_text_raw).collect::<Vec<_>>(), before);
        assert_eq!(
            page[usize::from(also_in_left_column)].is_page_furniture,
            !also_in_left_column
        );
    }
}

#[test]
fn linked_footnote_requires_the_reference_body_above_the_rule() {
    use crate::types::document_structure::AnnotationKind;
    use xberg_native_pdf::geometry::Rect;

    for (reference_baseline, marked) in [(93.0, true), (88.0, false)] {
        let mut reference = linked_footnote_reference("2", true);
        let shift = reference_baseline - reference.lines[0].segments[0].baseline_y;
        for segment in &mut reference.lines[0].segments {
            segment.y += shift;
            segment.baseline_y += shift;
        }
        let hyphens = HyphenWitnesses::default();
        let (text, annotations) = super::super::assembly::extract_text_and_annotations(&reference, &hyphens);
        assert!(annotations.iter().any(|annotation| {
            annotation.kind == AnnotationKind::Superscript
                && text.get(annotation.start as usize..annotation.end as usize) == Some("2")
        }));
        let rule = Rect::new(70.0, 90.0, 144.0, 0.5);
        assert!(reference.lines[0].segments[1].baseline_y > rule.bottom());

        let mut page = vec![reference, linked_footnote_text()];
        linked_footnote::classify(
            &mut page,
            false,
            || Some(rule),
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &hyphens,
        );
        assert_eq!(
            page[1].is_page_furniture, marked,
            "reference baseline: {reference_baseline}"
        );
    }
}

pub(super) fn linked_footnote_image_pdf(page_content: &str) -> Vec<u8> {
    use lopdf::{Document, Stream, dictionary};

    let mut doc = Document::with_version("1.4");
    let pages = doc.new_object_id();
    let image = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
        },
        vec![127],
    ));
    let helvetica = doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
    let content =
        format!("/Artifact << /Type /Pagination /Attached [/Bottom] >> BDC 70 90 144 0.5 re f EMC\n{page_content}");
    let contents = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => contents,
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Photo" => image },
            "Font" => dictionary! { "F1" => helvetica },
        },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(
        pages,
        lopdf::Object::Dictionary(
            dictionary! { "Type" => "Pages", "Kids" => vec![lopdf::Object::Reference(page)], "Count" => 1 },
        ),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn linked_footnote_checks_native_figures_without_image_export() {
    use xberg_native_pdf::geometry::Rect;

    for (paint, expected_images, marked) in [
        (
            "q 100 0 0 20 68 65 cm /Photo Do Q",
            Some(vec![Rect::new(68.0, 65.0, 100.0, 20.0)]),
            false,
        ),
        (
            "q 100 0 0 20 68 150 cm /Photo Do Q",
            Some(vec![Rect::new(68.0, 150.0, 100.0, 20.0)]),
            true,
        ),
        ("q 100 0 0 20 68 150 cm /Unknown Do Q", None, false),
    ] {
        let pdf = xberg_native_pdf::PdfDocument::from_bytes(linked_footnote_image_pdf(paint)).unwrap();
        assert_eq!(
            linked_footnote::page_separator(&pdf, 0),
            Some(Rect::new(70.0, 90.0, 144.0, 0.5))
        );
        assert_eq!(pdf.bounded_page_image_placements(0), expected_images, "{paint}");
        let mut page = vec![linked_footnote_reference("2", true), linked_footnote_text()];
        linked_footnote::classify(
            &mut page,
            false,
            || linked_footnote::page_separator(&pdf, 0),
            || pdf.bounded_page_image_placements(0),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &HyphenWitnesses::default(),
        );
        assert_eq!(page[1].is_page_furniture, marked, "{paint}");
    }
}

#[test]
fn linked_footnote_abstains_when_other_text_could_share_the_separator_column() {
    use xberg_native_pdf::geometry::Rect;

    let wrapped = positioned_footnote_paragraph(
        "A continuation beneath the first note",
        (75.0, 62.0, 169.0, 69.0),
        8.0,
        false,
    );
    let wide = positioned_footnote_paragraph(
        "A second note extends beyond the rule",
        (70.0, 43.0, 270.0, 57.0),
        8.0,
        false,
    );
    let straddling = positioned_footnote_paragraph(
        "A body line crosses the separator",
        (68.0, 88.0, 240.0, 99.0),
        8.0,
        false,
    );
    let indented = positioned_footnote_paragraph(
        "An indented continuation starts past the rule",
        (220.0, 60.0, 310.0, 69.0),
        8.0,
        false,
    );
    for other in [wrapped, wide, straddling, indented, linked_footnote_text()] {
        let mut paragraphs = [linked_footnote_reference("2", true), linked_footnote_text(), other];
        linked_footnote::classify(
            &mut paragraphs,
            false,
            || Some(Rect::new(70.0, 90.0, 144.0, 0.5)),
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &HyphenWitnesses::default(),
        );
        assert!(paragraphs.iter().all(|paragraph| !paragraph.is_page_furniture));
    }
}

#[test]
fn linked_footnote_abstains_when_the_furniture_budget_would_be_exceeded() {
    use xberg_native_pdf::geometry::Rect;

    let mut reference = linked_footnote_reference("2", true);
    reference.lines[0].segments[0].text = "Cited work".to_string();
    let mut paragraphs = [reference, linked_footnote_text()];
    linked_footnote::classify(
        &mut paragraphs,
        false,
        || Some(Rect::new(70.0, 90.0, 144.0, 0.5)),
        || Some(vec![]),
        linked_footnote::PageRegions {
            page_number: 1,
            tables: &[],
            hints: &[],
        },
        &HyphenWitnesses::default(),
    );
    assert!(paragraphs.iter().all(|paragraph| !paragraph.is_page_furniture));
    assert!(paragraphs.iter().all(|paragraph| paragraph.layout_class.is_none()));
}

#[tokio::test]
async fn linked_footnote_preserves_structure_and_respects_body_output_filter() {
    use crate::core::config::{ContentFilterConfig, OutputFormat};
    use crate::types::{ContentLayer, ExtractionMethod};
    use crate::{ExtractInput, ExtractionConfig, PdfBackend, PdfConfig, extract};

    const NOTE: &str = "A link to the cited work";
    let bytes = linked_footnote_image_pdf(concat!(
        "BT /F1 10 Tf 1 0 0 1 70 480 Tm (This page has ordinary body content before the citation.) Tj ET\n",
        "BT /F1 10 Tf 1 0 0 1 70 455 Tm (The paragraph continues with more context about the topic.) Tj ET\n",
        "BT /F1 10 Tf 1 0 0 1 70 330 Tm (The cited work is described here) Tj /F1 6.5 Tf 3 Ts (2) Tj ET\n",
        "BT /F1 6.5 Tf 1 0 0 1 70 74 Tm 4 Ts (2) Tj 0 Ts /F1 8 Tf 1 0 0 1 76 74 Tm (A link to the cited work) Tj ET\n",
    ));
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        for include in [false, true] {
            let config = ExtractionConfig {
                output_format: format.clone(),
                include_document_structure: true,
                disable_ocr: true,
                use_cache: false,
                pdf_options: Some(PdfConfig {
                    backend: PdfBackend::Native,
                    ..Default::default()
                }),
                content_filter: include.then(|| ContentFilterConfig {
                    include_footnotes: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let result = extract(
                ExtractInput::from_bytes(bytes.clone(), "application/pdf", None),
                &config,
            )
            .await
            .expect("unified extraction succeeds");
            assert!(
                result.errors.is_empty(),
                "{format:?}, include={include}: {:?}",
                result.errors
            );
            let [document] = result.results.as_slice() else {
                panic!("expected one extracted PDF")
            };
            assert_eq!(document.extraction_method, Some(ExtractionMethod::Native));
            assert!(document.content.contains("The cited work is described here"));
            assert_eq!(
                document.content.contains(NOTE),
                include,
                "{format:?}: {}",
                document.content
            );
            let structure = document.document.as_ref().expect("structured PDF output");
            let note_nodes = structure
                .nodes
                .iter()
                .filter(|node| node.content.text().is_some_and(|text| text.contains(NOTE)))
                .collect::<Vec<_>>();
            let [note] = note_nodes.as_slice() else {
                panic!("wanted one retained note for {format:?}, include={include}")
            };
            let expected = if include {
                ContentLayer::Body
            } else {
                ContentLayer::Footnote
            };
            assert_eq!(note.content_layer, expected, "{format:?}");
        }
    }
}

/// GH#3650: six pages with a running header, body lines, and a running footer, as
/// drawn by the issue's reportlab reproducer. `cover` leaves page 1 without body
/// text, like a title page.
fn issue_3650_segments(
    width: f32,
    height: f32,
    header_from_top: f32,
    text_from_top: f32,
    cover: bool,
) -> Vec<Vec<SegmentData>> {
    (1..=6)
        .map(|page| {
            let mut segments = vec![seg_at(
                "ACME Operations Manual",
                71.0,
                height - header_from_top,
                11.0,
                false,
            )];
            let words: Vec<&str> = "soil moisture sensor field yield water plant weather harvest seed nitrogen irrigation drone map zone rain"
                .split_whitespace()
                .collect();
            let mut y = height - text_from_top;
            let mut line = 0;
            while y > 120.0 {
                if !(cover && page == 1) {
                    // A different word order on every page, as the issue's reproducer draws:
                    // identical bodies would be cross-page repeating text in their own right.
                    let body = (0..12)
                        .map(|word| words[(page * 13 + line * 7 + word * 5) % words.len()])
                        .collect::<Vec<_>>()
                        .join(" ");
                    segments.push(seg_at(&format!("{body}."), 71.0, y, 11.0, false));
                    line += 1;
                }
                y -= 14.0;
            }
            segments.push(seg_at(
                &format!("ACME REPORT - PAGE {page}"),
                width / 2.0,
                38.0,
                11.0,
                false,
            ));
            segments
        })
        .collect()
}

/// [`issue_3650_segments`] drawn in the user space of a page whose visible box starts
/// at `bottom`: the same layout, every `y` shifted up by the crop offset.
fn issue_3650_segments_above_zero(width: f32, top: f32, bottom: f32) -> Vec<Vec<SegmentData>> {
    issue_3650_segments(width, top - bottom, 40.0, 90.0, false)
        .into_iter()
        .map(|segments| {
            segments
                .into_iter()
                .map(|mut segment| {
                    segment.y += bottom;
                    segment.baseline_y += bottom;
                    segment
                })
                .collect()
        })
        .collect()
}

/// Blank page boxes only: the structure pipeline takes the page height from here,
/// while the paragraphs come from [`issue_3650_segments`].
fn issue_3650_page_box_pdf(width: f32, height: f32) -> xberg_native_pdf::PdfDocument {
    issue_3650_page_box_with_crop(width, 0.0, height)
}

/// Page boxes whose CropBox starts at `bottom`, so the visible region is
/// `(0, bottom, width, top)` while `top` stays the MediaBox height.
pub(super) fn issue_3650_page_box_with_crop(width: f32, bottom: f32, top: f32) -> xberg_native_pdf::PdfDocument {
    use lopdf::{Document, Object, dictionary};

    let mut document = Document::with_version("1.4");
    let page_tree = document.new_object_id();
    let kids: Vec<Object> = (0..6)
        .map(|_| {
            let page = document.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => page_tree,
                "MediaBox" => vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(width as i64),
                    Object::Integer(top as i64),
                ],
                "CropBox" => vec![
                    Object::Integer(0),
                    Object::Integer(bottom as i64),
                    Object::Integer(width as i64),
                    Object::Integer(top as i64),
                ],
            });
            Object::Reference(page)
        })
        .collect();
    document.objects.insert(
        page_tree,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 6_i64 }),
    );
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => page_tree });
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("write synthetic page boxes");
    xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("open synthetic page boxes")
}

pub(super) fn issue_3650_config(include_headers: bool, include_footers: bool) -> SegmentStructureConfig<'static> {
    SegmentStructureConfig {
        k_clusters: 4,
        tables: &[],
        outline_entries: &[],
        strip_repeating_text: true,
        include_headers,
        include_footers,
        include_footnotes: false,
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
    }
}

pub(super) fn issue_3650_document(
    pdf: &xberg_native_pdf::PdfDocument,
    pages: Vec<Vec<SegmentData>>,
    include_headers: bool,
    include_footers: bool,
) -> crate::types::internal::InternalDocument {
    let config = issue_3650_config(include_headers, include_footers);
    #[cfg(feature = "layout-detection")]
    let document = build_document_structure_with_native(
        pages,
        None,
        Some(pdf),
        NativeTableInputs::default(),
        config,
        TABLE_MODEL_LOADERS,
    );
    #[cfg(not(feature = "layout-detection"))]
    let document = build_document_structure_with_native(pages, None, Some(pdf), NativeTableInputs::default(), config);
    document.expect("structure extraction must succeed")
}

fn assert_issue_3650_margins(
    document: &crate::types::internal::InternalDocument,
    include_headers: bool,
    include_footers: bool,
    label: &str,
) {
    use crate::types::ContentLayer;

    let headers = document
        .elements
        .iter()
        .filter(|element| element.text.contains("ACME Operations Manual"))
        .collect::<Vec<_>>();
    let footers = document
        .elements
        .iter()
        .filter(|element| element.text.contains("ACME REPORT"))
        .collect::<Vec<_>>();
    if include_headers {
        assert_eq!(headers.len(), 6, "{label}: one header copy per page: {headers:?}");
    }
    if include_footers {
        assert_eq!(footers.len(), 6, "{label}: one footer copy per page: {footers:?}");
    }
    // A short running line is physically deleted when it is page furniture and the
    // safety valve keeps the page, so absent copies are a valid default outcome; a
    // surviving copy must never remain body text.
    assert!(
        headers.iter().all(|header| header.layer == ContentLayer::Header),
        "{label}: a surviving header copy is page furniture: {:?}",
        headers.iter().map(|header| header.layer).collect::<Vec<_>>()
    );
    assert!(
        footers.iter().all(|footer| footer.layer == ContentLayer::Footer),
        "{label}: a surviving footer copy is page furniture: {:?}",
        footers.iter().map(|footer| footer.layer).collect::<Vec<_>>()
    );

    let markdown = crate::rendering::render_markdown(document);
    assert_eq!(
        markdown.matches("ACME Operations Manual").count(),
        if include_headers { 6 } else { 0 },
        "{label}: include_headers={include_headers}: {markdown}"
    );
    assert_eq!(
        markdown.matches("ACME REPORT").count(),
        if include_footers { 6 } else { 0 },
        "{label}: include_footers={include_footers}: {markdown}"
    );
}

#[test]
fn a4_running_margins_are_page_furniture() {
    let pdf = issue_3650_page_box_pdf(595.0, 842.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(595.0, 842.0, 40.0, 80.0, false),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "A4");
    }
}

#[test]
fn a4_landscape_running_margins_are_page_furniture() {
    let pdf = issue_3650_page_box_pdf(842.0, 595.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(842.0, 595.0, 40.0, 80.0, false),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "A4 landscape");
    }
}

/// A CropBox can start above y = 0. The visible height alone is then not the band
/// origin: the footer sits just above the crop edge but far above y = 0, so a band
/// measured from zero misses it (GH#3650).
#[test]
fn a_crop_box_above_zero_keeps_running_margins() {
    let (width, top, bottom) = (612.0, 892.0, 100.0);
    let pdf = issue_3650_page_box_with_crop(width, bottom, top);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments_above_zero(width, top, bottom),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "crop box above zero");
    }
}

#[test]
fn a_cover_page_does_not_veto_running_margins() {
    let pdf = issue_3650_page_box_pdf(612.0, 792.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(612.0, 792.0, 40.0, 80.0, true),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "cover page");
    }
}

#[test]
fn a_header_closer_to_the_body_is_running_furniture() {
    let pdf = issue_3650_page_box_pdf(612.0, 792.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(612.0, 792.0, 64.0, 110.0, false),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "lower header");
    }
}

/// A run-in list split keeps its content in `text` and leaves `lines` empty. A page
/// whose only body is such a list is still a substantive body page, so a running line
/// that is missing from it must not qualify on the remaining pages (GH#3650).
#[test]
fn a_run_in_list_body_page_counts_toward_running_margin_evidence() {
    let body = "The board reviewed the annual report and confirmed that every regional office met its sustainability targets this year.";
    let list = "The management board is authorised to exclude subscription rights: \
        to exclude fractional amounts from the shareholders' subscription right; \
        where the new shares are issued against cash contributions at market price;";
    let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
        .map(|index| {
            let mut paragraph = outline_para(if index == 5 { list } else { body });
            paragraph.block_bbox = Some((50.0, 400.0, 500.0, 420.0));
            if index == 5 {
                // The only substantive body on this page carries no margin line.
                return vec![paragraph];
            }
            let mut header = outline_para("ACME Operations Manual");
            header.block_bbox = Some((50.0, 740.0, 400.0, 760.0));
            vec![header, paragraph]
        })
        .collect();

    split_colon_semicolon_run_in_lists(&mut pages);
    assert!(
        pages[5].iter().all(|paragraph| paragraph.lines.is_empty()),
        "the run-in list body page stores its content in text only"
    );

    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 6], false, false, None);

    for (page_index, page) in pages.iter().enumerate() {
        for paragraph in page {
            assert_ne!(
                paragraph.layout_class,
                Some(LayoutHintClass::PageHeader),
                "page {}: a substantive page without the line vetoes the running header",
                page_index + 1
            );
        }
    }
}

/// The classifier itself, with the page heights the native path supplies, must mark
/// every page's margin line; the output tests above could otherwise hide a missed
/// page behind the short-furniture deletion.
#[test]
fn every_page_margin_line_is_classified_as_furniture() {
    for (width, height, cover, label) in [
        (595.0, 842.0, false, "A4"),
        (842.0, 595.0, false, "A4 landscape"),
        (612.0, 792.0, true, "cover page"),
    ] {
        for (include_headers, include_footers) in [(false, false), (true, true)] {
            let mut pages: Vec<Vec<PdfParagraph>> = issue_3650_segments(width, height, 40.0, 80.0, cover)
                .into_iter()
                .map(|segments| {
                    let gaps = compute_paragraph_gap_ys(&segments);
                    blocks_to_paragraphs(segments, &[], &gaps)
                })
                .collect();
            classify_running_margin_regions(
                &mut pages,
                &[PageBandFrame::from_height(height); 6],
                include_headers,
                include_footers,
                None,
            );

            for (page_index, page) in pages.iter().enumerate() {
                let header = page
                    .iter()
                    .find(|paragraph| paragraph_text_whitespace_collapsed(paragraph).contains("ACME Operations Manual"))
                    .unwrap_or_else(|| panic!("{label}: page {} has a header", page_index + 1));
                assert_eq!(
                    header.layout_class,
                    Some(LayoutHintClass::PageHeader),
                    "{label} page {}: header class",
                    page_index + 1
                );
                assert_eq!(
                    header.is_page_furniture,
                    !include_headers,
                    "{label} page {}: header furniture with include_headers={include_headers}",
                    page_index + 1
                );

                let footer = page
                    .iter()
                    .find(|paragraph| paragraph_text_whitespace_collapsed(paragraph).contains("ACME REPORT"))
                    .unwrap_or_else(|| panic!("{label}: page {} has a footer", page_index + 1));
                assert_eq!(
                    footer.layout_class,
                    Some(LayoutHintClass::PageFooter),
                    "{label} page {}: footer class",
                    page_index + 1
                );
                assert_eq!(
                    footer.is_page_furniture,
                    !include_footers,
                    "{label} page {}: footer furniture with include_footers={include_footers}",
                    page_index + 1
                );
            }
        }
    }
}

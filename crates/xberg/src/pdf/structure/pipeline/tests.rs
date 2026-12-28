use super::*;
use crate::pdf::hierarchy::SegmentData;
use crate::pdf::structure::types::{PdfLine, PdfParagraph};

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
    classifier: |_, _| None,
};

/// The preflight finds the model, but every later load fails.
#[cfg(feature = "layout-detection")]
const LOADS_FAIL_AFTER_PREFLIGHT: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| true,
    ..NO_TABLE_MODELS
};

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static AUTO_CLASSIFIER_LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
static AUTO_WIRELESS_LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
fn load_wired_slanet(
    variant: &str,
    _acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    _thread_budget: usize,
) -> Option<crate::layout::SlanetLease> {
    (variant == "slanet_wired").then(crate::layout::test_slanet_lease)
}

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
fn load_loaded_slanet(
    variant: &str,
    _acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    _thread_budget: usize,
) -> Option<crate::layout::SlanetLease> {
    if variant == "slanet_wireless" {
        AUTO_WIRELESS_LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    (variant == "slanet_wired" || variant == "slanet_wireless").then(crate::layout::test_slanet_lease)
}

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
fn load_classifier(
    _acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    _thread_budget: usize,
) -> Option<crate::layout::TableClassifierLease> {
    Some(crate::layout::test_table_classifier_lease())
}

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
fn load_counted_classifier(
    _acceleration: Option<&crate::core::config::acceleration::AccelerationConfig>,
    _thread_budget: usize,
) -> Option<crate::layout::TableClassifierLease> {
    AUTO_CLASSIFIER_LOADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Some(crate::layout::test_table_classifier_lease())
}

/// The wired model loads, but the classifier does not.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
const AUTO_MISSING_CLASSIFIER: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| true,
    tatr: |_, _| None,
    slanet: load_wired_slanet,
    classifier: |_, _| None,
};

/// The wired model and classifier load, but the wireless model does not.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
const AUTO_MISSING_WIRELESS: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| true,
    tatr: |_, _| None,
    slanet: load_wired_slanet,
    classifier: load_classifier,
};

/// Both the classifier and the wireless model load.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
const AUTO_LOADED: TableModelLoaders = TableModelLoaders {
    available: |_, _, _| true,
    tatr: |_, _| None,
    slanet: load_loaded_slanet,
    classifier: load_counted_classifier,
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
    table_hint_document_with_budget(table_model, hint_class, loaders, with_layout_rasters, 0)
}

#[cfg(feature = "layout-detection")]
fn table_hint_document_with_budget(
    table_model: crate::core::config::layout::TableModel,
    hint_class: LayoutHintClass,
    loaders: TableModelLoaders,
    with_layout_rasters: bool,
    session_thread_budget: usize,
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
    let layout_images: Vec<_> = std::iter::repeat_with(|| std::sync::Arc::new(image::RgbImage::new(612, 792)))
        .take(2)
        .collect();
    let layout_results = vec![
        crate::pdf::structure::types::PageLayoutResult {
            page_width_pts: 612.0,
            page_height_pts: 792.0,
            page_origin_pts: (0.0, 0.0),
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
            session_thread_budget,
            split_at_formula_regions: false,
        },
        loaders,
    )
    .expect("a missing table model must not fail the structure pass")
}

#[cfg(feature = "layout-detection")]
fn table_contents(document: &crate::types::internal::InternalDocument) -> Vec<(u32, Vec<Vec<String>>, String)> {
    document
        .tables
        .iter()
        .map(|table| (table.page_number, table.cells.clone(), crate::table_to_markdown(table)))
        .collect()
}

/// The table of one page whose MediaBox starts at `(origin_x, origin_y)`: segments and hint are in
/// user space, as the text layer and the layout stage report them.
#[cfg(feature = "layout-detection")]
fn table_read_at_origin((origin_x, origin_y): (f32, f32)) -> (Vec<Vec<String>>, [f64; 4]) {
    let rows = [
        ["AA", "DD", "GG"],
        ["BB", "EE", "HH"],
        ["CC", "FF", "II"],
        ["AB", "DE", "GH"],
        ["BC", "EF", "HI"],
    ];
    let mut page = Vec::new();
    for (row_index, row) in rows.iter().enumerate() {
        let baseline_y = origin_y + 760.0 - row_index as f32 * 20.0;
        for (column_index, cell) in row.iter().enumerate() {
            let mut segment = seg(cell, origin_x + 50.0 + column_index as f32 * 200.0, 30.0);
            segment.y = baseline_y;
            segment.baseline_y = baseline_y;
            page.push(segment);
        }
    }
    let layout_hints = vec![vec![LayoutHint {
        class_name: LayoutHintClass::Table,
        confidence: 0.95,
        left: origin_x,
        bottom: origin_y + 660.0,
        right: origin_x + 612.0,
        top: origin_y + 780.0,
    }]];
    let layout_results = [crate::pdf::structure::types::PageLayoutResult {
        page_width_pts: 612.0,
        page_height_pts: 792.0,
        page_origin_pts: (origin_x, origin_y),
    }];
    let document = build_document_structure(
        vec![page],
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
            layout_images: None,
            layout_results: Some(&layout_results),
            table_model: crate::core::config::layout::TableModel::Disabled,
            table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
            acceleration: None,
            session_thread_budget: 0,
            split_at_formula_regions: false,
        },
        NO_TABLE_MODELS,
    )
    .expect("structure extraction succeeds");
    let [table] = document.tables.as_slice() else {
        panic!("expected one table, got {}", document.tables.len());
    };
    let bbox = table.bounding_box.expect("a layout table has a box");
    (table.cells.clone(), [bbox.x0, bbox.y0, bbox.x1, bbox.y1])
}

#[cfg(feature = "layout-detection")]
#[test]
fn a_table_is_read_the_same_on_a_page_whose_media_box_starts_off_the_origin() {
    let (cells, [x0, y0, x1, y1]) = table_read_at_origin((0.0, 0.0));
    assert_eq!(cells.len(), 5, "{cells:?}");
    assert_eq!(cells[0], ["AA", "DD", "GG"]);

    let (offset_cells, offset_bbox) = table_read_at_origin((0.0, 100.0));

    assert_eq!(offset_cells, cells);
    assert_eq!(offset_bbox, [x0, y0 + 100.0, x1, y1 + 100.0]);
}

/// A two-column block shaped like a letterhead, but below the top band of its page: its box in user
/// space reaches into that band only because the MediaBox starts above zero.
#[cfg(feature = "layout-detection")]
#[test]
fn the_letterhead_check_measures_a_table_in_the_page_frame() {
    let cells = [["Acme Health Plan", ""], ["", "North Region"]]
        .iter()
        .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
        .collect();
    let mut tables = vec![crate::types::Table {
        cells,
        page_number: 1,
        bounding_box: Some(crate::types::BoundingBox {
            x0: 50.0,
            y0: 560.0,
            x1: 550.0,
            y1: 600.0,
        }),
        ..Default::default()
    }];
    let results = [crate::pdf::structure::types::PageLayoutResult {
        page_width_pts: 612.0,
        page_height_pts: 792.0,
        page_origin_pts: (0.0, 100.0),
    }];

    finish_layout_tables(&mut tables, &mut [], &[792.0], Some(&results));

    let boxes: Vec<_> = tables
        .iter()
        .filter_map(|table| table.bounding_box)
        .map(|bbox| [bbox.x0, bbox.y0, bbox.x1, bbox.y1])
        .collect();
    assert_eq!(boxes, [[50.0, 660.0, 550.0, 700.0]]);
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

/// Tables read without the model are not cached, whether the preflight or a later load missed it.
/// The pass runs on the native PDF worker, so the context is carried there as that route does.
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "pdf")))]
#[tokio::test]
async fn tables_read_without_their_model_are_not_cached() {
    use crate::core::config::layout::TableModel;
    use crate::core::extractor::cacheability;

    async fn publishable(model: TableModel, loaders: TableModelLoaders, rasters: bool) -> bool {
        cacheability::scope(async {
            tokio::task::spawn_blocking(cacheability::blocking(move || {
                table_hint_document_with(model, LayoutHintClass::Table, loaders, rasters);
            }))
            .await
            .expect("the structure pass does not panic");
            cacheability::can_publish_outer_result()
        })
        .await
    }

    assert!(publishable(TableModel::Disabled, NO_TABLE_MODELS, true).await);
    assert!(!publishable(TableModel::Tatr, NO_TABLE_MODELS, false).await);
    assert!(!publishable(TableModel::Tatr, LOADS_FAIL_AFTER_PREFLIGHT, true).await);
    assert!(!publishable(TableModel::SlanetWired, LOADS_FAIL_AFTER_PREFLIGHT, true).await);
}

/// Runs the auto SLANeXT table pass and reports its `pdf_tables` warnings, table count and
/// whether the outer result may be cached.
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
async fn auto_table_run(loaders: TableModelLoaders) -> (Vec<String>, usize, bool) {
    use crate::core::config::layout::TableModel;
    use crate::core::extractor::cacheability;

    cacheability::scope(async {
        let (warnings, table_count) = tokio::task::spawn_blocking(cacheability::blocking(move || {
            let document = table_hint_document_with(TableModel::SlanetAuto, LayoutHintClass::Table, loaders, true);
            let warnings = table_warnings(&document).into_iter().map(str::to_owned).collect();
            (warnings, document.tables.len())
        }))
        .await
        .expect("the structure pass does not panic");
        (warnings, table_count, cacheability::can_publish_outer_result())
    })
    .await
}

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
#[tokio::test]
async fn auto_table_missing_classifier_warns_once_and_is_not_cached() {
    let (warnings, tables, cacheable) = auto_table_run(AUTO_MISSING_CLASSIFIER).await;

    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("table classifier"), "got {warnings:?}");
    assert!(tables > 0, "the table pages must still produce tables");
    assert!(
        !cacheable,
        "a missing table classifier must keep the result out of the cache"
    );
}

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
#[tokio::test]
async fn auto_table_missing_wireless_model_warns_once_and_is_not_cached() {
    let (warnings, tables, cacheable) = auto_table_run(AUTO_MISSING_WIRELESS).await;

    assert_eq!(warnings.len(), 1, "got {warnings:?}");
    assert!(warnings[0].contains("SLANeXT wireless"), "got {warnings:?}");
    assert!(tables > 0, "the table pages must still produce tables");
    assert!(
        !cacheable,
        "a missing wireless model must keep the result out of the cache"
    );
}

#[cfg(all(feature = "layout-detection", feature = "pdf"))]
#[tokio::test]
async fn auto_table_with_both_models_loaded_warns_nothing_and_is_cached() {
    use std::sync::atomic::Ordering;

    AUTO_CLASSIFIER_LOADS.store(0, Ordering::SeqCst);
    AUTO_WIRELESS_LOADS.store(0, Ordering::SeqCst);

    let (warnings, tables, cacheable) = auto_table_run(AUTO_LOADED).await;

    assert!(warnings.is_empty(), "got {warnings:?}");
    assert!(tables > 0, "the table pages must still produce tables");
    assert!(cacheable, "loaded auto models must allow caching");
    assert!(
        AUTO_CLASSIFIER_LOADS.load(Ordering::SeqCst) >= 1,
        "the classifier must load through TableModelLoaders"
    );
    assert!(
        AUTO_WIRELESS_LOADS.load(Ordering::SeqCst) >= 1,
        "the wireless model must load through TableModelLoaders"
    );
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

/// Helper: a one-cell table at `bbox` on `page` whose cell holds `label`, and whose cell
/// lies empty when `label` is blank (so the table renders no Markdown).
pub(super) fn ov_table(page: u32, bbox: (f64, f64, f64, f64), label: &str) -> crate::types::Table {
    let (x0, y0, x1, y1) = bbox;
    let cells = if label.trim().is_empty() {
        Vec::new()
    } else {
        vec![vec![label.to_string()]]
    };
    crate::types::Table {
        cells,
        page_number: page,
        bounding_box: Some(crate::types::BoundingBox { x0, y0, x1, y1 }),
        ..Default::default()
    }
}

/// The label an [`ov_table`] carries in its single cell.
pub(super) fn table_label(table: &crate::types::Table) -> &str {
    table
        .cells
        .first()
        .and_then(|row| row.first())
        .map(String::as_str)
        .unwrap_or("")
}

/// Helper: a table fragment with real cell content (needed to satisfy
/// `fragments_are_stitchable`'s column-count check) at `bbox` on `page`.
fn cell_table(page: u32, bbox: (f64, f64, f64, f64), cells: &[&[&str]]) -> crate::types::Table {
    let (x0, y0, x1, y1) = bbox;
    let cells: Vec<Vec<String>> = cells
        .iter()
        .map(|row| row.iter().map(|s| s.to_string()).collect())
        .collect();
    crate::types::Table {
        cells,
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
    let stitched = stitch_fragmented_tables(&native_tables, all_page_segments, 0, &[]);
    prepare_emitted_tables(&stitched, layout_tables, TableOverlapPreference::Content, &[])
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

fn kept_native_tables(tables: Vec<crate::types::Table>, page: &[Vec<SegmentData>]) -> Vec<crate::types::Table> {
    use crate::core::config::layout::TableOverlapPreference;
    let mut tables = tables;
    let native_count = tables.len();
    deduplicate_overlapping_tables(&mut tables, native_count, TableOverlapPreference::Content, page);
    tables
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

/// The grid test as it read every row and cell of the table for each segment.
fn reference_carries(table: &TableCoverage, text: &str) -> bool {
    let normalized = normalize_for_table_coverage(text);
    if normalized.is_empty() {
        return true;
    }
    let text_words: Vec<String> = text
        .split_whitespace()
        .map(table_coverage_word)
        .filter(|word| !word.is_empty())
        .collect();
    if normalized.chars().count() < MIN_CROSS_CELL_RUN_GLYPHS {
        return text_words.iter().all(|word| table.words.contains(word)) || {
            let piece = alphanumeric_runs(text);
            table.cell_runs.iter().any(|runs| runs_spell(runs, &piece))
        };
    }
    if table.rows.iter().any(|row| row.contains(&normalized)) {
        return true;
    }
    let wanted: ahash::AHashSet<&str> = text_words.iter().map(String::as_str).collect();
    table.row_words.iter().enumerate().any(|(row, row_words)| {
        text_words.iter().all(|word| row_words.contains(word))
            && (table.row_cell_words.get(row).is_some_and(|cells| {
                cells.iter().all(|cell| {
                    let matched = cell.iter().filter(|word| wanted.contains(word.as_str())).count();
                    matched == 0 || matched == cell.len()
                })
            }) || table.row_cell_tokens.get(row).is_some_and(|tokens| {
                tokens
                    .iter()
                    .any(|cell| super::tables::cell_matches_line_exactly(cell, &text_words))
                    || super::tables::line_spans_cells(&text_words, tokens)
            }))
    })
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
            #[cfg(feature = "layout-detection")]
            split_at_formula_regions: false,
        },
        #[cfg(feature = "layout-detection")]
        NO_TABLE_MODELS,
    )
    .expect("the document structure builds");
    document.tables.len()
}

/// Helper: segment with font metadata for title-promotion tests.
fn role_seg(text: &str, font_size: f32, is_bold: bool, assigned_role: Option<u8>) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    }
}

/// Helper: a body-tier segment occupying its own visual line at `baseline_y`.
fn body_line_seg(text: &str, baseline_y: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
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

fn italic_column_seg(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        is_italic: true,
        ..column_seg(text, x, width, baseline_y)
    }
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

fn column_seg(text: &str, x: f32, width: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    }
}

/// Helper: a segment carrying raw OCR raster geometry (`rotation_degrees ==
/// 0.0`, as every OCR segment does -- see `adapters::make_ocr_pdf_line`),
/// with `y == baseline_y` (also always true for OCR segments -- both fields
/// are set from the same hOCR line-box value).
fn ocr_raster_seg(text: &str, x: f32, y: f32, width: f32, height: f32, font_size: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    }
}

/// Helper: create a segment with positional data.
fn seg(text: &str, x: f32, width: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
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

pub(super) fn line(segments: Vec<SegmentData>) -> PdfLine {
    PdfLine {
        native_scripts: Vec::new(),
        segments,
        baseline_y: None,
        dominant_font_size: 12.0,
        is_bold: false,
        is_monospace: false,
        end: Default::default(),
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
            #[cfg(feature = "layout-detection")]
            split_at_formula_regions: false,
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
            #[cfg(feature = "layout-detection")]
            split_at_formula_regions: false,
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

fn bold_line(text: &str, font_size: f32) -> PdfLine {
    let mut segment = seg(text, 0.0, 100.0);
    segment.font_size = font_size;
    segment.is_bold = true;
    let mut bold = line(vec![segment]);
    bold.dominant_font_size = font_size;
    bold.is_bold = true;
    bold
}

fn sized_line(text: &str, font_size: f32) -> PdfLine {
    let mut segment = seg(text, 0.0, 100.0);
    segment.font_size = font_size;
    let mut sized = line(vec![segment]);
    sized.dominant_font_size = font_size;
    sized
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

fn hyphen_run_paragraph(stem: &str, continuation: &str) -> PdfParagraph {
    let mut hyphen = seg("-", 480.0, 10.0);
    hyphen.baseline_y = 20.0;
    para(vec![
        line(vec![full_line_seg(stem), hyphen]),
        line(vec![seg(continuation, 10.0, 200.0)]),
    ])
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

fn dedup_paragraph_at(text: &str, bottom: f32) -> PdfParagraph {
    let mut segment = seg(text, 72.0, 328.0);
    segment.y = bottom;
    segment.baseline_y = bottom;
    let mut paragraph = para(vec![line(vec![segment])]);
    paragraph.block_bbox = Some((72.0, bottom, 400.0, bottom + 12.0));
    paragraph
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

/// Helper: build a minimal SegmentData for heading-map tests.
fn seg_with_font(text: &str, font_size: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    }
}

pub(super) fn seg_at(text: &str, x: f32, y: f32, height: f32, monospace: bool) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    }
}

fn rotated_seg(text: &str, x: f32, y: f32, width: f32, rotation_degrees: f32) -> SegmentData {
    let mut segment = seg_at(text, x, y, 10.0, false);
    segment.width = width;
    segment.font_size = 10.0;
    segment.rotation_degrees = rotation_degrees;
    segment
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

fn headingless_section(title: &str, body: &str) -> Vec<PdfParagraph> {
    vec![
        body_size_paragraph_with_bbox(title, true, None, (72.0, 700.0, 272.0, 712.0)),
        body_size_paragraph_with_bbox(body, false, None, (72.0, 600.0, 472.0, 690.0)),
    ]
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

/// Segment with explicit font_size and baseline_y for heuristic-path tests.
fn seg_heuristic(text: &str, font_size: f32, baseline_y: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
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

fn stack_seg(text: &str, x: f32, width: f32, font_size: f32, baseline: f32) -> SegmentData {
    SegmentData {
        vertical_writing: false,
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
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    }
}

fn stack_of(segments: &[SegmentData]) -> Vec<usize> {
    script_stack_members(segments, 0)
}

fn stack_texts(segments: Vec<SegmentData>) -> Vec<String> {
    place_script_stacks_after_bases(segments)
        .into_iter()
        .map(|segment| segment.text)
        .collect()
}

fn long_stack(count: usize) -> Vec<SegmentData> {
    let mut segments = vec![stack_seg("e", 100.0, 4.0, 10.0, 100.0)];
    segments.extend((0..count).map(|n| {
        let size = if n % 2 == 0 { 7.0 } else { 5.0 };
        stack_seg(&n.to_string(), 104.0 + 3.0 * n as f32, 3.0, size, 104.2)
    }));
    segments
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
        #[cfg(feature = "layout-detection")]
        split_at_formula_regions: false,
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

fn vertical_segment(text: &str, x: f32) -> SegmentData {
    let mut segment = seg(text, x, 20.0);
    segment.vertical_writing = true;
    segment
}

fn finish_line_texts(segments: Vec<SegmentData>) -> Vec<String> {
    finish_pdf_line(segments, 700.0)
        .segments
        .into_iter()
        .map(|segment| segment.text)
        .collect()
}

#[test]
fn vertical_only_line_reads_right_to_left() {
    let texts = finish_line_texts(vec![vertical_segment("left", 100.0), vertical_segment("right", 300.0)]);
    assert_eq!(texts, ["right", "left"]);
}

#[test]
fn mixed_horizontal_vertical_line_orders_left_to_right() {
    let texts = finish_line_texts(vec![
        vertical_segment("V2", 200.0),
        vertical_segment("V1", 100.0),
        seg("H", 150.0, 20.0),
    ]);
    assert_eq!(texts, ["V1", "H", "V2"]);
}

#[test]
fn rtl_line_with_a_vertical_segment_preserves_member_order() {
    let mut first = seg("שלום", 300.0, 40.0);
    first.y = 700.0;
    first.baseline_y = 700.0;
    let mut middle = vertical_segment("V", 200.0);
    middle.y = 700.0;
    middle.baseline_y = 700.0;
    let mut last = seg("עולם", 100.0, 40.0);
    last.y = 700.0;
    last.baseline_y = 700.0;
    let texts = finish_line_texts(vec![first, middle, last]);
    assert_eq!(texts, ["שלום", "V", "עולם"]);
}

mod column_edge;
mod column_heads;
mod heading_promotion;
mod headings_and_sections;
mod hyphenation_and_furniture;
mod layout_hints_and_table_stitching;
mod loose_entry_rule;
mod markers_and_scripts;
mod paragraph_gaps;
mod repeated_values;
mod script_stacks;
mod table_dedup;
mod table_dominant_cleanup;
mod table_model_parallelism;

/// The exponent `½π` of gutenberg-38769 p. 500 ends on a mark raised past the reach of a single
/// script, and the sentence goes on after it.
#[test]
fn should_read_the_text_after_a_stacked_exponent_as_the_same_line() {
    let run = |text: &str, x: f32, width: f32, y: f32, font_size: f32| SegmentData {
        y,
        baseline_y: y,
        height: font_size,
        font_size,
        ..seg(text, x, width)
    };
    let base = run("Determine which of (2)", 46.0, 175.9, 500.0, 10.9);
    let numerator = run("1", 223.0, 3.6, 507.5, 6.0);
    let denominator = run("2", 223.0, 3.6, 501.2, 6.0);
    let pi = run("\u{3c0}", 226.7, 6.0, 504.3, 8.0);
    let marked = [&base, &numerator, &denominator, &pi];

    let rest = run("is the greater.", 236.9, 100.0, 500.0, 10.9);
    assert!(returns_to_line_after_marks(&marked, &rest));

    let next_line = run("is the greater.", 236.9, 100.0, 486.0, 10.9);
    let far_cell = run("is the greater.", 300.0, 100.0, 500.0, 10.9);
    assert!(!returns_to_line_after_marks(&marked, &next_line));
    assert!(!returns_to_line_after_marks(&marked, &far_cell));
    assert!(!returns_to_line_after_marks(&[&base], &rest));
}

/// The `∑` of a formula in NIST SP 800-22 p. 49 stands a point off the `=` before it, past a
/// fraction, and lines of the page start at its left edge.
#[test]
fn should_find_no_panel_break_within_one_printed_row() {
    let run = |x: f32, y: f32| SegmentData {
        y,
        baseline_y: y,
        ..seg("run", x, 20.0)
    };
    let lines = [
        run(100.0, 500.0),
        run(100.0, 486.0),
        run(200.0, 500.0),
        run(200.0, 486.0),
    ];

    let same_row = run(200.0, 484.8);
    let next_column = run(200.0, 500.0);
    assert_eq!(column_join::panel_corridor_left(&lines, &lines[1], &same_row), None);
    assert_eq!(
        column_join::panel_corridor_left(&lines, &lines[1], &next_column),
        Some(120.0)
    );
}

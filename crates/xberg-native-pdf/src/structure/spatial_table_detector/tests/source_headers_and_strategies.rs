use super::*;

#[test]
fn test_line_clustering_horizontal_separation() {
    let lines = vec![
        make_rect_path(10.0, 100.0, 50.0, 20.0), // Table 1: x=10..60 ~keep
        make_rect_path(80.0, 100.0, 50.0, 20.0), // Table 2: x=80..130 (20pt gap) ~keep
    ];
    let config = TableDetectionConfig::default();
    let clusters = group_lines_into_clusters(&lines, &config);
    assert_eq!(
        clusters.len(),
        2,
        "Should find 2 separate table regions even if nearby horizontally"
    );
}

/// GH#1656: a page-sized background rectangle unions every primitive on
/// the page into one cluster (`is_table_primitive`'s `<1000pt` bound
/// admits an A4/Letter page). Document-level callers
/// (`document/tables.rs`) now drop such rectangles via
/// `PathContent::is_page_frame_rectangle` before calling
/// `group_lines_into_clusters`. This documents both the pre-fix
/// behavior (frame present → 1 cluster) and the fixed behavior (frame
/// filtered → the table, the footer rule, and the figure border stay
/// in 3 separate clusters). ~keep
#[test]
fn test_gh1656_page_frame_unions_clusters_until_caller_filters_it() {
    let media_box = (0.0, 0.0, 595.28, 842.0);
    let page_frame = make_rect_path(0.0, 0.0, 595.28, 842.0);

    // A small ruled 2-column table, matching the reporter's control
    // page 2 bbox (x[45.36,321.84] y[472.70,609.50]). ~keep
    let table_lines = vec![
        make_v_line(45.36, 472.70, 136.80),
        make_v_line(321.84, 472.70, 136.80),
        make_h_line(45.36, 609.50, 276.48),
        make_h_line(45.36, 472.70, 276.48),
    ];
    // A full-page-width footer rule, far below the table (y gap far
    // beyond the 3pt cluster expansion) — legitimate ruling, not
    // furniture. ~keep
    let footer_rule = make_h_line(0.0, 48.30, 595.28);
    // A figure border, far from both the table and the footer rule in
    // both axes. ~keep
    let figure_border = make_rect_path(400.0, 700.0, 100.0, 80.0);

    let mut all = vec![page_frame];
    all.extend(table_lines.clone());
    all.push(footer_rule.clone());
    all.push(figure_border.clone());

    let config = TableDetectionConfig::default();
    let clusters_with_frame = group_lines_into_clusters(&all, &config);
    assert_eq!(
        clusters_with_frame.len(),
        1,
        "page-sized background rect must union every primitive (documents today's defect)"
    );

    let filtered: Vec<_> = all
        .into_iter()
        .filter(|p| !p.is_page_frame_rectangle(media_box))
        .collect();
    assert_eq!(
        filtered.len(),
        6,
        "the filter must remove exactly the page frame and nothing else"
    );

    let clusters_without_frame = group_lines_into_clusters(&filtered, &config);
    assert_eq!(
        clusters_without_frame.len(),
        3,
        "table, footer rule, and figure border must stay separate once the frame is filtered"
    );
}

/// GH#1656: with per-cell segmented rules, `build_grid_from_lines` found all 24 cells and
/// 12 row bands, yet the table came back as its last two rows. `split_table_at_section_dividers`
/// treated every internal H rule as a section divider, because every V segment terminates
/// at every rule in this drawing style, split the table into one-row pieces and dropped
/// the pieces below `min_table_cells`. A rule that *every* V rule stops at carries no
/// section information when the same is true of every other rule on the table. ~keep
#[test]
fn gh1656_per_cell_segmented_rules_keep_every_row_of_the_table() {
    let (spans, paths) = gh1656_segmented_rule_table();
    let table_paths: Vec<_> = paths.into_iter().filter(|p| p.is_table_primitive()).collect();
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        ..Default::default()
    };

    let (groups, _, _) = build_grid_from_lines(&table_paths, &[], &[], &config);
    assert_eq!(groups.len(), 1, "fixture assumption: one cell group");
    assert_eq!(
        groups[0].cells.len(),
        24,
        "fixture assumption: the grid itself is complete"
    );
    assert_eq!(groups[0].ys.len(), 13, "fixture assumption: 12 row bands");

    let tables = detect_tables_with_lines(&spans, &table_paths, &config);
    assert_eq!(tables.len(), 1, "one table, not one-row fragments: {tables:?}");
    let table = &tables[0];
    assert_eq!(table.col_count, 2);
    assert_eq!(
        table.rows.len(),
        12,
        "every row band must survive, got {:?}",
        table
            .rows
            .iter()
            .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        table.rows[0].cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        ["1", "130"]
    );
    assert_eq!(
        table.rows[11].cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
        ["12", "295"]
    );
}

#[test]
fn source_header_complete_shaded_bold_labels_have_one_header_row() {
    let tables = source_header_probe(["Item", "Count", "Status"], &[0], &[0], None, 0.0);
    assert!(tables[0].has_header);
    assert!(tables[0].rows[0].is_header);
    assert!(tables[0].rows[0].cells.iter().all(|cell| cell.is_header));
    assert!(tables[0].rows[1..].iter().all(|row| !row.is_header));
}

#[test]
fn source_header_bold_numeric_first_row_is_not_promoted() {
    let tables = source_header_probe(["10", "20", "30"], &[0], &[0], None, 0.0);
    assert!(!tables[0].has_header);
    assert!(tables[0].rows.iter().all(|row| !row.is_header));
}

#[test]
fn source_header_bold_body_is_not_promoted_to_a_second_tier() {
    let tables = source_header_probe(["Item", "Count", "Status"], &[0, 1], &[0], None, 0.0);
    assert!(!tables[0].rows[1].is_header);
    assert!(tables[0].rows[1].cells.iter().all(|cell| !cell.is_header));
}

#[test]
fn source_header_bold_without_independent_shading_is_not_promoted() {
    let tables = source_header_probe(["Item", "Count", "Status"], &[0], &[], None, 0.0);
    assert!(!tables[0].has_header);
}

#[test]
fn source_header_body_shading_does_not_prove_a_leading_header() {
    let tables = source_header_probe(["Item", "Count", "Status"], &[0], &[0, 1, 2], None, 0.0);
    assert!(!tables[0].has_header);
}

#[test]
fn source_header_partial_shading_is_not_promoted() {
    let tables = source_header_probe(["Item", "Count", "Status"], &[0], &[0], Some(1), 0.0);
    assert!(!tables[0].has_header);
    assert!(tables[0].rows.iter().all(|row| !row.is_header));
}

#[test]
fn source_header_overpainted_shading_does_not_promote_bold_labels() {
    let tables = source_header_probe(["Item", "Count", "Status"], &[0], &[0], None, 20.0);
    let table = &tables[0];
    assert!(!table.has_header);
    assert!(table.rows.iter().flat_map(|row| &row.cells).all(|cell| !cell.is_header));
    assert_eq!(
        table.rows[0]
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<Vec<_>>(),
        ["Item", "Count", "Status"]
    );
}

#[test]
fn source_header_partial_overpaint_applies_the_visible_coverage_threshold() {
    for (height, expected) in [(1.0, true), (2.0, true), (3.0, false)] {
        let tables = source_header_probe(["Item", "Count", "Status"], &[0], &[0], None, height);
        assert_eq!(tables[0].has_header, expected, "overpaint height {height}");
    }
}

#[test]
fn nested_fill_multiline_padding_does_not_create_rules_in_a_closed_cell() {
    let (mut rules, outer, inner) = nested_fill_source();
    rules.extend([outer, inner]);
    let (horizontal, vertical) = extract_edges(&rules);
    assert!(
        horizontal.iter().all(|edge| [0., 40.].contains(&edge.coord)),
        "{horizontal:?}"
    );
    assert!(
        vertical.iter().all(|edge| [0., 80.].contains(&edge.coord)),
        "{vertical:?}"
    );
    assert!(!horizontal.is_empty() && !vertical.is_empty());
}

#[test]
fn nested_fill_stroked_inset_keeps_its_own_boundaries() {
    let (mut rules, outer, mut inner) = nested_fill_source();
    inner.stroke_color = Some(Color::black());
    rules.extend([outer, inner]);
    let (horizontal, vertical) = extract_edges(&rules);
    assert!(horizontal.iter().any(|edge| edge.coord == 10.));
    assert!(vertical.iter().any(|edge| edge.coord == 4.));
}

#[test]
fn nested_fill_without_independent_rules_keeps_both_rectangles() {
    let (_, outer, inner) = nested_fill_source();
    let (horizontal, vertical) = extract_edges(&[outer, inner]);
    assert!(horizontal.iter().any(|edge| edge.coord == 10.));
    assert!(vertical.iter().any(|edge| edge.coord == 4.));
}

#[test]
fn nested_fill_different_color_keeps_its_own_boundaries() {
    let (mut rules, outer, mut inner) = nested_fill_source();
    inner.fill_color = Some(Color::new(0.5, 0.5, 0.5));
    rules.extend([outer, inner]);
    let (horizontal, vertical) = extract_edges(&rules);
    assert!(horizontal.iter().any(|edge| edge.coord == 10.));
    assert!(vertical.iter().any(|edge| edge.coord == 4.));
}

#[test]
fn nested_fill_partial_overlap_keeps_its_own_boundaries() {
    use crate::elements::PathContent;
    let (mut rules, outer, inner) = nested_fill_source();
    let mut overlap = PathContent::rect(4., 30., 72., 20.);
    overlap.stroke_color = inner.stroke_color;
    overlap.fill_color = inner.fill_color;
    rules.extend([outer, overlap]);
    let (horizontal, vertical) = extract_edges(&rules);
    assert!(horizontal.iter().any(|edge| edge.coord == 30.));
    assert!(vertical.iter().any(|edge| edge.coord == 4.));
}

#[test]
fn nested_fill_missing_any_outer_rule_keeps_inner_boundaries() {
    for missing in 0..4 {
        let (mut rules, outer, inner) = nested_fill_source();
        assert_eq!(rules.len(), 4);
        rules.remove(missing);
        rules.extend([outer, inner]);
        let (horizontal, vertical) = extract_edges(&rules);
        assert!(
            horizontal.iter().any(|edge| edge.coord == 10.),
            "missing rule {missing}"
        );
        assert!(vertical.iter().any(|edge| edge.coord == 4.), "missing rule {missing}");
    }
}

#[test]
fn source_cell_merges_retain_all_aligned_labels_and_value_rows() {
    let (spans, paths) = aligned_multilabel_source();
    let tables = detect_tables_with_lines(&spans, &paths, &TableDetectionConfig::strict());
    assert_eq!(tables.len(), 1);
    assert_eq!((tables[0].rows.len(), tables[0].col_count), (4, 3));
    let mut expected: Vec<_> = spans.iter().map(|span| serde_json::to_string(span).unwrap()).collect();
    let mut actual: Vec<_> = tables[0]
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .flat_map(|cell| &cell.spans)
        .map(|span| serde_json::to_string(span).unwrap())
        .collect();
    expected.sort();
    actual.sort();
    assert_eq!(actual.len(), 12, "all twelve independently drawn source words survive");
    assert_eq!(
        actual, expected,
        "source geometry, style and occurrence identity survive exactly once"
    );
    for (index, row) in tables[0].rows.iter().enumerate() {
        for column in [1, 2] {
            assert!(
                row.cells
                    .iter()
                    .any(|cell| cell.text == format!("Value{index}col{column}"))
            );
        }
    }
    let labels = tables[0]
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .find(|cell| cell.text.contains("Label0"))
        .unwrap();
    assert_eq!(
        labels.rowspan, 4,
        "one physically closed left cell spans four value rows"
    );
    assert_eq!(labels.text, "Label0\nLabel1\nLabel2\nLabel3");
}

#[test]
fn source_header_band_keeps_one_label_across_two_drawn_bands() {
    let (spans, paths) = two_header_band_source(false);
    let tables = header_band_tables(&spans, &paths);
    assert_eq!(tables.len(), 1);
    assert_merge_source_once(&tables[0], &spans);
    assert_eq!(tables[0].rows.len(), 4);
    assert_eq!(tables[0].rows[0].cells[0].text, "Requirements");
    assert_eq!(tables[0].rows[0].cells[0].rowspan, 2);
    assert_eq!(tables[0].rows[1].cells.len(), 2);
    assert!(
        tables[0].rows[..2]
            .iter()
            .all(|row| row.is_header && row.cells.iter().all(|cell| cell.is_header))
    );
}

#[test]
fn source_header_band_refuses_two_labels_aligned_to_separate_value_rows() {
    let (spans, paths) = two_header_band_source(true);
    let tables = header_band_tables(&spans, &paths);
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].rows.len(), 4);
    assert_eq!(tables[0].rows[0].cells[0].text, "Label0");
    assert_eq!(tables[0].rows[1].cells[0].text, "Label1");
    assert!(
        tables
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| &row.cells)
            .all(|cell| cell.rowspan == 1)
    );
}

#[test]
fn source_header_band_refuses_numeric_spanning_labels() {
    let (mut spans, paths) = two_header_band_source(false);
    spans[2].text = "2026".into();
    let tables = header_band_tables(&spans, &paths);
    assert!(
        tables
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| &row.cells)
            .all(|cell| cell.rowspan == 1)
    );
}

#[test]
fn source_header_band_requires_independent_shading() {
    let (spans, mut paths) = two_header_band_source(false);
    paths.pop();
    let tables = header_band_tables(&spans, &paths);
    assert!(
        tables
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| &row.cells)
            .all(|cell| cell.rowspan == 1)
    );
}

#[test]
fn source_header_band_requires_closed_left_geometry() {
    let (spans, mut paths) = two_header_band_source(false);
    paths[1] = crate::elements::PathContent::line(80., 80., 240., 80.);
    let tables = header_band_tables(&spans, &paths);
    assert!(
        tables
            .iter()
            .flat_map(|table| &table.rows)
            .flat_map(|row| &row.cells)
            .all(|cell| cell.rowspan == 1)
    );
}

#[test]
fn source_merge_deduplicates_the_same_source_id_in_covered_cells() {
    let mut fixture = merge_source_fixture();
    fixture.merges[0][0].rowspan = 2;
    fixture.merges[1][0].covered = true;
    let first = fixture.grid.cells[0][0][0];
    let last = fixture.grid.cells[1][0][0];
    fixture.grid.cells[1][0] = vec![first, last, first];
    let table = grid_to_table(&fixture.grid, &fixture.spans, Some(fixture.merges));
    assert_merge_source_once(&table, &fixture.spans);
    assert_eq!(table.rows[0].cells[0].text, "Cell00\nCell10");
}

#[test]
fn source_merge_does_not_take_an_adjacent_independent_anchor() {
    let mut fixture = merge_source_fixture();
    fixture.merges[0][0].colspan = 2;
    let table = grid_to_table(&fixture.grid, &fixture.spans, Some(fixture.merges));
    assert_merge_source_once(&table, &fixture.spans);
    assert_eq!(table.rows[0].cells[0].text, "Cell00");
    assert_eq!(table.rows[0].cells[1].text, "Cell01");
}

#[test]
fn source_merge_bounds_an_oversized_footprint_without_taking_other_anchors() {
    let mut fixture = merge_source_fixture();
    fixture.merges[0][0].colspan = u32::MAX;
    fixture.merges[0][0].rowspan = u32::MAX;
    fixture.merges[1][0].covered = true;
    let table = grid_to_table(&fixture.grid, &fixture.spans, Some(fixture.merges));
    assert_merge_source_once(&table, &fixture.spans);
    assert_eq!(table.rows[0].cells[0].text, "Cell00\nCell10");
    assert_eq!((table.rows[0].cells[0].rowspan, table.rows[0].cells[0].colspan), (2, 3));
}

/// An agenda-style table has 3 real columns (Time @72,
/// Activity @200, Team @420). The Activity cell holds multiple words
/// laid out with wide gaps ("Receiving Dock Inspection"), each at a
/// distinct X that occurs in only ONE row. Greedy column clustering
/// turns every word X into a column; the cross-row text-edge
/// detector must instead recover the 3 real columns whose edges
/// recur across rows. Asserts the detected table has 3 columns, not
/// one-per-word.
#[test]
fn test_issue6_agenda_words_not_split_into_columns() {
    // y descending = rows top→bottom. 4 rows incl. header. ~keep
    let spans = vec![
        create_test_span("Time", 72.0, 638.6, 24.4, 12.0),
        create_test_span("Activity", 200.0, 638.6, 34.8, 12.0),
        create_test_span("Team", 420.0, 638.6, 28.1, 12.0),
        create_test_span("06:00 - 07:00", 72.0, 610.6, 61.1, 12.0),
        create_test_span("Receiving", 200.0, 610.6, 43.9, 12.0),
        create_test_span("Dock", 249.9, 610.6, 22.8, 12.0),
        create_test_span("Inspection", 278.7, 610.6, 45.6, 12.0),
        create_test_span("Inbound Team", 420.0, 610.6, 65.7, 12.0),
        create_test_span("07:00 - 09:00", 72.0, 582.6, 61.1, 12.0),
        create_test_span("Bulk", 200.0, 582.6, 19.5, 12.0),
        create_test_span("Putaway", 225.4, 582.6, 38.3, 12.0),
        create_test_span("Slotting", 282.5, 582.6, 33.4, 12.0),
        create_test_span("Warehouse Ops", 420.0, 582.6, 73.5, 12.0),
        create_test_span("09:00 - 11:00", 72.0, 554.6, 61.1, 12.0),
        create_test_span("Pick", 200.0, 554.6, 18.9, 12.0),
        create_test_span("Wave", 230.0, 554.6, 24.0, 12.0),
        create_test_span("Processing", 262.0, 554.6, 48.0, 12.0),
        create_test_span("Fulfillment", 420.0, 554.6, 55.0, 12.0),
    ];
    let config = TableDetectionConfig::default();
    let tables = detect_tables_from_spans(&spans, &config);
    // Either no table (acceptable — agenda is borderline tabular) or
    // a table with the 3 real columns. What must NOT happen: a table
    // with one column per Activity word (>= 5 columns). ~keep
    if let Some(t) = tables.first() {
        let ncols = t.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0);
        assert!(
            ncols <= 4,
            "agenda must not fragment Activity words into columns; got {} cols",
            ncols
        );
    }
}

#[test]
fn test_lines_strategy_no_lines_returns_empty() {
    let spans = vec![
        create_test_span("A", 10.0, 100.0, 10.0, 10.0),
        create_test_span("B", 50.0, 100.0, 10.0, 10.0),
        create_test_span("C", 10.0, 80.0, 10.0, 10.0),
        create_test_span("D", 50.0, 80.0, 10.0, 10.0),
    ];
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        ..TableDetectionConfig::default()
    };
    assert!(detect_tables_with_lines(&spans, &[], &config).is_empty());
}

#[test]
fn test_horizontal_lines_only_strategy_no_false_positives() {
    let spans = vec![
        create_test_span("A", 10.0, 100.0, 10.0, 10.0),
        create_test_span("B", 50.0, 100.0, 10.0, 10.0),
        create_test_span("C", 10.0, 80.0, 10.0, 10.0),
        create_test_span("D", 50.0, 80.0, 10.0, 10.0),
    ];
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Both,
        ..TableDetectionConfig::default()
    };
    assert!(detect_tables_with_lines(&spans, &[], &config).is_empty());
}

/// Text-only spatial fallback for line-less tables.
///
/// `text_fallback = true` is now the default on `TableDetectionConfig` (the
/// prose-shape filter and ≥3-row guard suppress the false positives that
/// previously motivated a `false` default).  With the default and the `Both`
/// strategy, `detect_tables_with_lines` with an empty lines slice falls
/// through to the text-based path and detects the grid from span alignment
/// alone.  Callers that explicitly want the conservative
/// "no ruling lines → no tables" behaviour set `text_fallback = false` and
/// the `extract_page_tables` early-return guard in document.rs short-circuits
/// before this code is reached.
///
/// This test directly calls `detect_tables_with_lines` with an empty lines
/// slice to verify that the text-based path inside it finds the table.
#[test]
fn test_text_fallback_detects_lineless_grid() {
    let spans = vec![
        create_test_span("Pos", 10.0, 200.0, 25.0, 10.0),
        create_test_span("Boat", 50.0, 200.0, 25.0, 10.0),
        create_test_span("Pts", 90.0, 200.0, 20.0, 10.0),
        create_test_span("1", 10.0, 180.0, 25.0, 10.0),
        create_test_span("Alpha", 50.0, 180.0, 25.0, 10.0),
        create_test_span("14", 90.0, 180.0, 20.0, 10.0),
        create_test_span("2", 10.0, 160.0, 25.0, 10.0),
        create_test_span("Beta", 50.0, 160.0, 25.0, 10.0),
        create_test_span("17", 90.0, 160.0, 20.0, 10.0),
        create_test_span("3", 10.0, 140.0, 25.0, 10.0),
        create_test_span("Gamma", 50.0, 140.0, 25.0, 10.0),
        create_test_span("21", 90.0, 140.0, 20.0, 10.0),
    ];

    // With the Both strategy, NO lines, and text_fallback explicitly
    // enabled, the text-based fallback inside detect_tables_with_lines
    // fires and finds the grid.  The default no longer enables
    // text_fallback to avoid spurious tables on report-style PDFs that
    // would otherwise be double-emitted by extract_text. ~keep
    let config = TableDetectionConfig {
        text_fallback: true,
        ..TableDetectionConfig::default()
    };
    let tables = detect_tables_with_lines(&spans, &[], &config);
    assert_eq!(
        tables.len(),
        1,
        "Text-only fallback in detect_tables_with_lines should detect the grid (got {:?} tables)",
        tables.len()
    );
    let t = &tables[0];
    assert_eq!(t.col_count, 3, "Should detect 3 columns");
    assert_eq!(t.rows.len(), 4, "Should detect 4 rows");
}

/// Verify that when no lines are present and `text_fallback = false` (the default),
/// the guard in `extract_page_tables` (outside `detect_tables_with_lines`) would
/// prevent the text path from running.  We simulate this at the config level: using
/// a `Lines`-only strategy ensures `detect_tables_with_lines` returns nothing when
/// paths are empty — confirming the safety contract for the public API path.
#[test]
fn test_text_fallback_disabled_lines_strategy_returns_empty() {
    let spans = vec![
        create_test_span("Pos", 10.0, 200.0, 25.0, 10.0),
        create_test_span("Boat", 50.0, 200.0, 25.0, 10.0),
        create_test_span("Pts", 90.0, 200.0, 20.0, 10.0),
        create_test_span("1", 10.0, 180.0, 25.0, 10.0),
        create_test_span("Alpha", 50.0, 180.0, 25.0, 10.0),
        create_test_span("14", 90.0, 180.0, 20.0, 10.0),
    ];
    // Lines-only strategy: no lines → no tables.  This is what the public
    // extract_tables() API uses after the early-return guard fires. ~keep
    let config = TableDetectionConfig::strict(); // strict() uses Lines/Lines ~keep
    let tables = detect_tables_with_lines(&spans, &[], &config);
    assert!(
        tables.is_empty(),
        "Lines-only strategy with no ruling lines should return no tables"
    );
}

#[test]
fn test_table_splitting_on_empty_row() {
    let spans = vec![
        create_test_span("T1-11", 20.0, 115.0, 10.0, 10.0),
        create_test_span("T1-12", 40.0, 115.0, 10.0, 10.0),
        create_test_span("T1-21", 20.0, 95.0, 10.0, 10.0),
        create_test_span("T1-22", 40.0, 95.0, 10.0, 10.0),
        create_test_span("T2-11", 20.0, 35.0, 10.0, 10.0),
        create_test_span("T2-12", 40.0, 35.0, 10.0, 10.0),
        create_test_span("T2-21", 20.0, 15.0, 10.0, 10.0),
        create_test_span("T2-22", 40.0, 15.0, 10.0, 10.0),
    ];
    let lines = vec![
        make_h_line(10.0, 130.0, 50.0),
        make_h_line(10.0, 110.0, 50.0),
        make_h_line(10.0, 90.0, 50.0),
        make_v_line(10.0, 90.0, 40.0),
        make_v_line(30.0, 90.0, 40.0),
        make_v_line(60.0, 90.0, 40.0),
        make_h_line(10.0, 50.0, 50.0),
        make_h_line(10.0, 30.0, 50.0),
        make_h_line(10.0, 10.0, 50.0),
        make_v_line(10.0, 10.0, 40.0),
        make_v_line(30.0, 10.0, 40.0),
        make_v_line(60.0, 10.0, 40.0),
        make_v_line(10.0, 50.0, 40.0),
    ];
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Both,
        vertical_strategy: TableStrategy::Both,
        ..TableDetectionConfig::default()
    };
    assert_eq!(detect_tables_with_lines(&spans, &lines, &config).len(), 2);
}

#[test]
fn test_detect_columns_invoice_4_columns() {
    let spans = vec![
        create_test_span("01/01", 50.0, 100.0, 50.0, 10.0),
        create_test_span("Widget", 130.0, 100.0, 220.0, 10.0),
        create_test_span("$100", 500.0, 100.0, 50.0, 10.0),
        create_test_span("$0", 600.0, 100.0, 50.0, 10.0),
        create_test_span("02/15", 50.0, 80.0, 50.0, 10.0),
        create_test_span("Service fee", 130.0, 80.0, 220.0, 10.0),
        create_test_span("$250", 500.0, 80.0, 50.0, 10.0),
        create_test_span("$50", 600.0, 80.0, 50.0, 10.0),
        create_test_span("03/20", 50.0, 60.0, 50.0, 10.0),
        create_test_span("Consulting", 130.0, 60.0, 220.0, 10.0),
        create_test_span("$500", 500.0, 60.0, 50.0, 10.0),
        create_test_span("$100", 600.0, 60.0, 50.0, 10.0),
    ];
    let config = TableDetectionConfig::default();
    let columns = detect_columns(&spans, config.column_tolerance, config.column_merge_threshold);
    assert_eq!(
        columns.len(),
        4,
        "Invoice with 4 distinct column groups should produce exactly 4 columns, got {}",
        columns.len()
    );
}

#[test]
fn test_detect_columns_merges_nearby_clusters() {
    let spans = vec![
        create_test_span("A", 50.0, 100.0, 30.0, 10.0),
        create_test_span("B", 130.0, 100.0, 30.0, 10.0),
        create_test_span("C", 50.0, 80.0, 30.0, 10.0),
        create_test_span("D", 135.0, 80.0, 30.0, 10.0),
        create_test_span("E", 50.0, 60.0, 30.0, 10.0),
        create_test_span("F", 140.0, 60.0, 30.0, 10.0),
    ];
    let config = TableDetectionConfig::default();
    let columns = detect_columns(&spans, config.column_tolerance, config.column_merge_threshold);
    assert_eq!(
        columns.len(),
        2,
        "Spans at x=130/135/140 should merge into 1 column, plus x=50 = 2 total, got {}",
        columns.len()
    );
}

#[test]
fn test_detect_columns_dense_pitch_stays_distinct() {
    // A dense numeric table: 6 columns on a 20pt pitch, each column's
    // spans sharing an exact left-x (so the *first* clustering pass,
    // gated on column_tolerance=15, keeps every column separate — this
    // isolates the merge-threshold pass specifically). Under the
    // default config's *fixed* 25pt column_merge_threshold, every
    // adjacent 20pt gap is below the threshold, so the old code fused
    // all 6 into 1. The threshold must scale down with this table's own
    // (much smaller than 25pt) pitch so the columns survive distinct. ~keep
    let mut spans = Vec::new();
    for row in 0..3 {
        let y = 100.0 - row as f32 * 20.0;
        for col in 0..6 {
            let x = 20.0 + col as f32 * 20.0;
            spans.push(create_test_span("9", x, y, 8.0, 10.0));
        }
    }
    let config = TableDetectionConfig::default();
    let columns = detect_columns(&spans, config.column_tolerance, config.column_merge_threshold);
    assert_eq!(
        columns.len(),
        6,
        "a 20pt-pitch dense table must keep all 6 columns distinct \
             despite the 25pt fixed merge_threshold, got {}",
        columns.len()
    );
}

#[test]
fn test_detect_columns_order_independent() {
    let spans_ordered = vec![
        create_test_span("A", 50.0, 100.0, 30.0, 10.0),
        create_test_span("B", 200.0, 100.0, 30.0, 10.0),
        create_test_span("C", 400.0, 100.0, 30.0, 10.0),
        create_test_span("D", 50.0, 80.0, 30.0, 10.0),
        create_test_span("E", 200.0, 80.0, 30.0, 10.0),
        create_test_span("F", 400.0, 80.0, 30.0, 10.0),
    ];
    let spans_reversed = vec![
        create_test_span("F", 400.0, 80.0, 30.0, 10.0),
        create_test_span("E", 200.0, 80.0, 30.0, 10.0),
        create_test_span("D", 50.0, 80.0, 30.0, 10.0),
        create_test_span("C", 400.0, 100.0, 30.0, 10.0),
        create_test_span("B", 200.0, 100.0, 30.0, 10.0),
        create_test_span("A", 50.0, 100.0, 30.0, 10.0),
    ];
    let config = TableDetectionConfig::default();
    let cols_ordered = detect_columns(&spans_ordered, config.column_tolerance, config.column_merge_threshold);
    let cols_reversed = detect_columns(&spans_reversed, config.column_tolerance, config.column_merge_threshold);
    assert_eq!(
        cols_ordered.len(),
        cols_reversed.len(),
        "Column count should be independent of span order"
    );
    let centers_ordered: Vec<f32> = cols_ordered.iter().map(|c| (c.x_center * 10.0).round()).collect();
    let centers_reversed: Vec<f32> = cols_reversed.iter().map(|c| (c.x_center * 10.0).round()).collect();
    assert_eq!(
        centers_ordered, centers_reversed,
        "Column centers should match regardless of input order"
    );
}

#[test]
fn test_detect_header_row_returns_none_when_no_heuristic_matches() {
    // All spans have same font size, none bold -- no header signal ~keep
    let spans = vec![
        create_test_span("A", 10.0, 100.0, 30.0, 10.0),
        create_test_span("B", 50.0, 100.0, 30.0, 10.0),
        create_test_span("C", 10.0, 80.0, 30.0, 10.0),
        create_test_span("D", 50.0, 80.0, 30.0, 10.0),
    ];
    let columns = detect_columns(&spans, 15.0, 25.0);
    let rows = detect_rows(&spans, 2.8);
    let grid = assign_spans_to_cells(&spans, &columns, &rows);
    let header = detect_header_row(&grid, &spans);
    assert_eq!(header, None, "Should return None when no heuristic matches");
}

#[test]
fn test_hierarchical_header_with_visual_heuristic() {
    let spans = vec![
        create_test_span("H1", 10.0, 115.0, 35.0, 10.0),
        create_test_span("H2", 55.0, 115.0, 35.0, 10.0),
        create_test_span("Col 1", 10.0, 95.0, 35.0, 10.0),
        create_test_span("Col 2", 55.0, 95.0, 35.0, 10.0),
        create_test_span("Data 1", 10.0, 75.0, 35.0, 10.0),
        create_test_span("Data 2", 55.0, 75.0, 35.0, 10.0),
    ];
    let lines = vec![
        make_line_path(10.0, 130.0, 90.0, 130.0),
        make_line_path(10.0, 110.0, 90.0, 110.0),
        make_line_path(10.0, 90.0, 90.0, 90.0),
        make_v_line(10.0, 70.0, 60.0),
        make_v_line(50.0, 70.0, 20.0),
        make_v_line(90.0, 70.0, 60.0),
    ];
    let config = TableDetectionConfig::default();
    let tables = detect_tables_with_lines(&spans, &lines, &config);
    assert_eq!(tables.len(), 1);
    assert!(tables[0].rows[0].is_header);
    assert!(tables[0].rows[1].is_header);
}

#[test]
fn test_intersection_basic_2x2_table() {
    let lines = vec![
        make_h_line(50.0, 100.0, 350.0),
        make_h_line(50.0, 200.0, 350.0),
        make_h_line(50.0, 300.0, 350.0),
        make_v_line(50.0, 100.0, 200.0),
        make_v_line(200.0, 100.0, 200.0),
        make_v_line(400.0, 100.0, 200.0),
    ];
    let spans = vec![
        create_test_span("A1", 120.0, 145.0, 20.0, 10.0),
        create_test_span("B1", 295.0, 145.0, 20.0, 10.0),
        create_test_span("A2", 120.0, 245.0, 20.0, 10.0),
        create_test_span("B2", 295.0, 245.0, 20.0, 10.0),
    ];
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 4,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };
    let tables = detect_tables_with_lines(&spans, &lines, &config);
    assert_eq!(tables.len(), 1, "Should detect exactly 1 table");
    let table = &tables[0];
    assert_eq!(table.rows.len(), 2, "Should have 2 rows");
    assert_eq!(table.col_count, 2, "Should have 2 columns");

    // Higher y = higher on page, so rows sorted descending by y.
    // Row at y=[200,300] (higher) comes first in display order.
    // Row at y=[100,200] (lower) comes second. ~keep
    let r0_texts: Vec<&str> = table.rows[0].cells.iter().map(|c| c.text.as_str()).collect();
    let r1_texts: Vec<&str> = table.rows[1].cells.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(r0_texts, vec!["A2", "B2"], "Top row (higher y) should be A2, B2");
    assert_eq!(r1_texts, vec!["A1", "B1"], "Bottom row (lower y) should be A1, B1");
}

#[test]
fn test_intersection_snap_and_merge_edges() {
    // Two H edges at y=100 and y=101.5 (within SNAP_TOL=3) should snap. ~keep
    let mut edges = vec![
        Edge {
            coord: 100.0,
            start: 0.0,
            end: 50.0,
        },
        Edge {
            coord: 101.5,
            start: 0.0,
            end: 50.0,
        },
    ];
    snap_and_merge(&mut edges);
    assert_eq!(edges.len(), 1, "Snapped edges should merge into 1");
    assert!((edges[0].coord - 100.0).abs() < 0.01);
}

#[test]
fn test_intersection_join_collinear_segments() {
    // Two segments on same coord, gap of 2pt (within JOIN_TOL=3). ~keep
    let mut edges = vec![
        Edge {
            coord: 100.0,
            start: 0.0,
            end: 50.0,
        },
        Edge {
            coord: 100.0,
            start: 52.0,
            end: 100.0,
        },
    ];
    snap_and_merge(&mut edges);
    assert_eq!(edges.len(), 1, "Collinear segments within 3pt should join");
    assert!((edges[0].start - 0.0).abs() < 0.01);
    assert!((edges[0].end - 100.0).abs() < 0.01);
}

#[test]
fn test_intersection_discard_short_edges() {
    let mut edges = vec![
        Edge {
            coord: 100.0,
            start: 0.0,
            end: 4.0,
        }, // 4pt < MIN_EDGE_LEN ~keep
        Edge {
            coord: 200.0,
            start: 0.0,
            end: 50.0,
        },
    ];
    snap_and_merge(&mut edges);
    assert_eq!(edges.len(), 1, "Short edge should be discarded");
    assert!((edges[0].coord - 200.0).abs() < 0.01);
}

#[test]
fn test_intersection_find_intersections_basic() {
    let h = vec![
        Edge {
            coord: 100.0,
            start: 0.0,
            end: 200.0,
        },
        Edge {
            coord: 200.0,
            start: 0.0,
            end: 200.0,
        },
    ];
    let v = vec![
        Edge {
            coord: 50.0,
            start: 50.0,
            end: 250.0,
        },
        Edge {
            coord: 150.0,
            start: 50.0,
            end: 250.0,
        },
    ];
    let pts = find_intersections(&h, &v);
    assert_eq!(pts.len(), 4, "2 H x 2 V = 4 intersections");
}

#[test]
fn test_intersection_no_crossing_means_no_intersection() {
    let h = vec![Edge {
        coord: 100.0,
        start: 0.0,
        end: 50.0,
    }];
    let v = vec![Edge {
        coord: 100.0,
        start: 0.0,
        end: 200.0,
    }];
    let pts = find_intersections(&h, &v);
    assert!(pts.is_empty(), "Non-crossing edges should produce no intersection");
}

#[test]
fn test_intersection_build_cells() {
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 100.0 },
        Intersection { x: 100.0, y: 100.0 },
    ];
    // Real drawn V edges spanning the full cell height, so the "four
    // corners are not four sides" containment check accepts the cell. ~keep
    let v_edges = [
        Edge {
            coord: 0.0,
            start: 0.0,
            end: 100.0,
        },
        Edge {
            coord: 100.0,
            start: 0.0,
            end: 100.0,
        },
    ];
    let cells = build_cells_from_intersections(&pts, &[], &v_edges, &[]);
    assert_eq!(cells.len(), 1, "4 corners should produce 1 cell");
}

#[test]
fn test_intersection_group_adjacent_cells() {
    let cells = vec![
        IntersectionCell {
            x1: 0.0,
            y1: 0.0,
            x2: 100.0,
            y2: 100.0,
            closed_box: false,
        },
        IntersectionCell {
            x1: 100.0,
            y1: 0.0,
            x2: 200.0,
            y2: 100.0,
            closed_box: false,
        },
    ];
    let groups = group_cells_into_tables(&cells);
    assert_eq!(groups.len(), 1, "Adjacent cells should be in 1 group");
}

#[test]
fn test_intersection_separate_tables() {
    let cells = vec![
        IntersectionCell {
            x1: 0.0,
            y1: 0.0,
            x2: 100.0,
            y2: 100.0,
            closed_box: false,
        },
        IntersectionCell {
            x1: 500.0,
            y1: 500.0,
            x2: 600.0,
            y2: 600.0,
            closed_box: false,
        },
    ];
    let groups = group_cells_into_tables(&cells);
    assert_eq!(groups.len(), 2, "Distant cells should be in separate groups");
}

/// xberg-io/xberg#1601: two disjoint bordered tables that happen to share
/// column X-positions (a common shape — same field layout repeated after a
/// section heading) are separated by a 40pt band with NO path of any kind
/// in it. `build_cells_from_intersections` accepts a cell as soon as its
/// four corners are independently-existing crossing points, with no check
/// that a drawn V edge actually spans the candidate cell's Y-range — so it
/// manufactures a phantom cell bridging the two tables' shared X columns
/// across the empty band, and the heading text sitting in the band gets
/// admitted into that phantom cell as a one-cell row of the merged table.
#[test]
fn gh1601_graphics_free_gap_does_not_bridge_two_tables() {
    let lines = vec![
        // Table B (lower): rows y=[10,30],[30,50], cols x=[10,30],[30,60]. ~keep
        make_h_line(10.0, 10.0, 50.0),
        make_h_line(10.0, 30.0, 50.0),
        make_h_line(10.0, 50.0, 50.0),
        make_v_line(10.0, 10.0, 40.0),
        make_v_line(30.0, 10.0, 40.0),
        make_v_line(60.0, 10.0, 40.0),
        // Table A (upper): SAME column X-positions, rows y=[90,110],[110,130].
        // The gap y=[50,90] (40pt) carries no path at all. ~keep
        make_h_line(10.0, 90.0, 50.0),
        make_h_line(10.0, 110.0, 50.0),
        make_h_line(10.0, 130.0, 50.0),
        make_v_line(10.0, 90.0, 40.0),
        make_v_line(30.0, 90.0, 40.0),
        make_v_line(60.0, 90.0, 40.0),
    ];
    let spans = vec![
        create_test_span("B21", 12.0, 12.0, 8.0, 10.0),
        create_test_span("B22", 35.0, 12.0, 8.0, 10.0),
        create_test_span("B11", 12.0, 32.0, 8.0, 10.0),
        create_test_span("B12", 35.0, 32.0, 8.0, 10.0),
        // The section heading, printed inside the graphics-free gap. ~keep
        create_test_span("HEADINGTAG", 12.0, 60.0, 20.0, 10.0),
        create_test_span("A21", 12.0, 92.0, 8.0, 10.0),
        create_test_span("A22", 35.0, 92.0, 8.0, 10.0),
        create_test_span("A11", 12.0, 112.0, 8.0, 10.0),
        create_test_span("A12", 35.0, 112.0, 8.0, 10.0),
    ];
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_from_intersections(&spans, &lines, &config);

    let heading_rows: Vec<&TableRow> = tables
        .iter()
        .flat_map(|t| t.rows.iter())
        .filter(|r| r.cells.iter().any(|c| c.text.contains("HEADINGTAG")))
        .collect();
    assert!(
        heading_rows.is_empty(),
        "the heading printed in the graphics-free gap must not become a row of either \
             table (it must stay out of the element stream as a table row entirely), got: \
             {heading_rows:?}"
    );
    assert_eq!(
        tables.len(),
        2,
        "two disjoint same-column grids separated by a graphics-free gap must remain \
             two tables, not be bridged into one, got: {tables:?}"
    );
}

/// Negative control for xberg-io/xberg#1601: a heading sitting INSIDE a
/// genuinely ruled band of ONE continuously-ruled table (real V edges span
/// every row, including the heading's) must stay part of that one table.
/// This is the shape the fix must not break — the issue's own page-2
/// control.
#[test]
fn gh1601_heading_row_inside_a_ruled_band_stays_in_one_table() {
    let lines = vec![
        make_h_line(10.0, 10.0, 50.0),
        make_h_line(10.0, 30.0, 50.0),
        make_h_line(10.0, 50.0, 50.0),
        make_h_line(10.0, 70.0, 50.0),
        // V edges span the FULL height across all three row bands —
        // this is one continuously-ruled table, not two abutting ones. ~keep
        make_v_line(10.0, 10.0, 60.0),
        make_v_line(30.0, 10.0, 60.0),
        make_v_line(60.0, 10.0, 60.0),
    ];
    let spans = vec![
        create_test_span("R11", 12.0, 12.0, 8.0, 10.0),
        create_test_span("R12", 35.0, 12.0, 8.0, 10.0),
        // The heading occupies only the left column of the middle row —
        // a real row of the table, ruled above and below. ~keep
        create_test_span("HEADINGTAG", 12.0, 32.0, 8.0, 10.0),
        create_test_span("R21", 12.0, 52.0, 8.0, 10.0),
        create_test_span("R22", 35.0, 52.0, 8.0, 10.0),
    ];
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_from_intersections(&spans, &lines, &config);

    assert_eq!(
        tables.len(),
        1,
        "a heading inside a genuinely ruled band must not split the table apart, got: {tables:?}"
    );
    assert_eq!(
        tables[0].rows.len(),
        3,
        "all three ruled rows, including the heading's, must stay in the one table, got: {:?}",
        tables[0]
    );
    let heading_present = tables[0]
        .rows
        .iter()
        .any(|r| r.cells.iter().any(|c| c.text.contains("HEADINGTAG")));
    assert!(
        heading_present,
        "the heading row must still be present in the one table"
    );
}

/// xberg-io/xberg#1601 follow-up: the containment check in
/// `build_cells_from_intersections` must use its OWN tolerance
/// (`CELL_RULE_SPAN_TOL`), not the X-axis `BAND_RULE_SPAN_TOL` (1.0pt) —
/// that value is too tight for legitimate per-cell rule padding. Direct,
/// low-level test of the gate itself (not the full pipeline): a single
/// row's V edges are drawn 3pt short of the row's true top and bottom on
/// BOTH ends (a realistic per-cell rule inset), well inside "a few
/// points" but past the old 1.0pt X-axis tolerance. The cell must still
/// form.
#[test]
fn gh1601_cell_rule_inset_a_few_points_still_forms_the_cell() {
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 20.0 },
        Intersection { x: 100.0, y: 20.0 },
    ];
    // Row is y=[0,20]; each V edge is inset 3pt from both ends
    // (y=[3,17]) instead of running the row's full height — ordinary
    // per-cell rule padding, not a phantom-table-bridging gap. ~keep
    let v_edges = [
        Edge {
            coord: 0.0,
            start: 3.0,
            end: 17.0,
        },
        Edge {
            coord: 100.0,
            start: 3.0,
            end: 17.0,
        },
    ];
    let cells = build_cells_from_intersections(&pts, &[], &v_edges, &[]);
    assert_eq!(
        cells.len(),
        1,
        "a V edge inset a few points from its own row's true boundary must still form the cell"
    );
}

/// Companion negative control, at the same low level: a 40pt gap between
/// two row bands (the shape from `gh1601_graphics_free_gap_does_not_bridge_two_tables`,
/// isolated to `build_cells_from_intersections` itself) must still be
/// rejected under the new, looser `CELL_RULE_SPAN_TOL` (6.0pt) — the
/// looser constant closes the false-negative gap on legitimate insets
/// without reopening the phantom-cell bug it was introduced to fix.
#[test]
fn gh1601_cell_rule_span_tol_does_not_reopen_the_gap_bridge() {
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 40.0 },
        Intersection { x: 100.0, y: 40.0 },
    ];
    // No V edge reaches anywhere near spanning y=[0,40] — each side's
    // edges only cover their own table's real rows, exactly like the
    // reporter's 54pt carrier gap and this file's 40pt fixture gap. ~keep
    let v_edges = [
        Edge {
            coord: 0.0,
            start: 0.0,
            end: 10.0,
        },
        Edge {
            coord: 100.0,
            start: 0.0,
            end: 10.0,
        },
        Edge {
            coord: 0.0,
            start: 30.0,
            end: 40.0,
        },
        Edge {
            coord: 100.0,
            start: 30.0,
            end: 40.0,
        },
    ];
    let cells = build_cells_from_intersections(&pts, &[], &v_edges, &[]);
    assert!(
        cells.is_empty(),
        "a 40pt graphics-free gap must still be rejected under the looser CELL_RULE_SPAN_TOL, got: {cells:?}"
    );
}

/// xberg-io/xberg#3377: two side-by-side ruled grids that share row bands but are separated
/// by a wide graphics-free X gap must not produce a cell across the gap. Crossings exist at
/// all four corners of that strip, but neither grid's H rules run across it, so each grid is
/// its own cell cluster.
#[test]
fn an_unruled_x_gap_between_side_by_side_groups_splits_them_into_two_clusters() {
    let edge = |coord, start, end| Edge { coord, start, end };
    // Left grid x=[0,40], right grid x=[240,280], both on row band y=[0,20]. ~keep
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 40.0, y: 0.0 },
        Intersection { x: 240.0, y: 0.0 },
        Intersection { x: 280.0, y: 0.0 },
        Intersection { x: 0.0, y: 20.0 },
        Intersection { x: 40.0, y: 20.0 },
        Intersection { x: 240.0, y: 20.0 },
        Intersection { x: 280.0, y: 20.0 },
    ];
    let h_edges = [
        edge(0.0, 0.0, 40.0),
        edge(0.0, 240.0, 280.0),
        edge(20.0, 0.0, 40.0),
        edge(20.0, 240.0, 280.0),
    ];
    let v_edges = [
        edge(0.0, 0.0, 20.0),
        edge(40.0, 0.0, 20.0),
        edge(240.0, 0.0, 20.0),
        edge(280.0, 0.0, 20.0),
    ];

    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[]);
    assert!(
        cells.iter().all(|cell| cell.x2 - cell.x1 <= MAX_UNRULED_CELL_X_GAP),
        "no cell may span the unrulled gap between the two grids, got: {cells:?}"
    );
    assert_eq!(
        group_cells_into_tables(&cells).len(),
        2,
        "each side-by-side grid must stay its own cell cluster, got: {cells:?}"
    );
}

#[test]
fn a_caption_in_the_gutter_does_not_join_side_by_side_groups() {
    let (pts, h_edges, v_edges) = gutter_fixture();
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[(140.0, 30.0)]);
    assert_eq!(cell_boxes(&cells), SPLIT_CELLS);
    assert_eq!(group_cells_into_tables(&cells).len(), 2);
}

#[test]
fn a_stray_span_in_the_gutter_does_not_join_side_by_side_groups() {
    let (pts, h_edges, v_edges) = gutter_fixture();
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[(140.0, 10.0)]);
    assert_eq!(cell_boxes(&cells), SPLIT_CELLS);
    assert_eq!(group_cells_into_tables(&cells).len(), 2);
}

#[test]
fn rotated_text_in_the_gutter_does_not_join_side_by_side_groups() {
    let (pts, h_edges, v_edges) = gutter_fixture();
    let mut spans = vec![
        create_test_span("rotated a", 100.0, 5.0, 40.0, 10.0),
        create_test_span("rotated b", 100.0, 25.0, 40.0, 10.0),
    ];
    for span in &mut spans {
        span.rotation_degrees = 90.0;
    }
    let centers = horizontal_text_centers(&spans);
    assert!(centers.is_empty(), "rotated spans must not count as column text");
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &centers);
    assert_eq!(cell_boxes(&cells), SPLIT_CELLS);
}

#[test]
fn a_vertical_writing_span_is_not_a_text_column_centre() {
    let mut span = create_test_span("v", 100.0, 5.0, 10.0, 10.0);
    span.wmode = 1;
    assert!(horizontal_text_centers(&[span]).is_empty());
}

#[test]
fn text_of_a_neighbouring_column_is_not_gutter_text() {
    let (pts, h_edges, v_edges) = gutter_fixture();
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[(39.0, 10.0), (39.0, 30.0)]);
    assert_eq!(cell_boxes(&cells), SPLIT_CELLS);
}

#[test]
fn a_two_line_caption_inside_one_row_band_is_not_a_text_column() {
    let (pts, h_edges, v_edges) = gutter_fixture();
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[(140.0, 22.0), (140.0, 24.0)]);
    assert_eq!(cell_boxes(&cells), SPLIT_CELLS);
}

#[test]
fn text_of_a_separate_lower_grid_is_not_evidence_for_the_upper_gutter() {
    let (mut pts, mut h_edges, mut v_edges) = gutter_fixture();
    let edge = |coord, start, end| Edge { coord, start, end };
    for y in [100.0, 120.0, 140.0] {
        for x in [100.0, 180.0] {
            pts.push(Intersection { x, y });
        }
        h_edges.push(edge(y, 100.0, 180.0));
    }
    v_edges.push(edge(100.0, 100.0, 140.0));
    v_edges.push(edge(180.0, 100.0, 140.0));
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[(140.0, 110.0), (140.0, 130.0)]);
    assert_eq!(
        cell_boxes(&cells),
        [
            (0.0, 0.0, 40.0, 20.0),
            (240.0, 0.0, 280.0, 20.0),
            (0.0, 20.0, 40.0, 40.0),
            (240.0, 20.0, 280.0, 40.0),
            (100.0, 100.0, 180.0, 120.0),
            (100.0, 120.0, 180.0, 140.0),
        ]
    );
}

#[test]
fn levels_of_an_unrelated_grid_do_not_split_or_forge_gutter_bands() {
    let (mut pts, mut h_edges, mut v_edges) = gutter_fixture();
    let edge = |coord, start, end| Edge { coord, start, end };
    for y in [10.0, 30.0] {
        for x in [400.0, 440.0] {
            pts.push(Intersection { x, y });
        }
        h_edges.push(edge(y, 400.0, 440.0));
    }
    v_edges.push(edge(400.0, 10.0, 30.0));
    v_edges.push(edge(440.0, 10.0, 30.0));
    let boxes = |centers: &[(f32, f32)]| {
        let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, centers);
        cell_boxes(&cells)
            .into_iter()
            .filter(|cell| cell.0 < 300.0)
            .collect::<Vec<_>>()
    };
    let caption = boxes(&[(140.0, 9.0), (140.0, 11.0)]);
    assert!(
        caption.iter().all(|cell| cell.2 - cell.0 <= MAX_UNRULED_CELL_X_GAP),
        "one caption must not forge two bands, got: {caption:?}"
    );
    let column = boxes(&[(140.0, 10.0), (140.0, 30.0)]);
    assert!(
        column.iter().any(|cell| (cell.0, cell.2) == (40.0, 240.0)),
        "a real two-band column must still bridge, got: {column:?}"
    );
}

#[test]
fn a_text_column_in_an_unruled_wide_span_keeps_the_grids_one_cluster() {
    let (pts, h_edges, v_edges) = gutter_fixture();
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[(140.0, 10.0), (140.0, 30.0)]);
    assert_eq!(
        cell_boxes(&cells),
        [
            (0.0, 0.0, 40.0, 20.0),
            (40.0, 0.0, 240.0, 20.0),
            (240.0, 0.0, 280.0, 20.0),
            (0.0, 20.0, 40.0, 40.0),
            (40.0, 20.0, 240.0, 40.0),
            (240.0, 20.0, 280.0, 40.0),
        ]
    );
    assert_eq!(group_cells_into_tables(&cells).len(), 1);
}

#[test]
fn a_ruled_table_with_an_unruled_text_column_is_one_grid_end_to_end() {
    use crate::elements::PathContent;
    let mut lines = Vec::new();
    for y in [0.0, 20.0, 40.0] {
        lines.push(PathContent::line(0.0, y, 40.0, y));
        lines.push(PathContent::line(240.0, y, 280.0, y));
    }
    for x in [0.0, 40.0, 240.0, 280.0] {
        lines.push(PathContent::line(x, 0.0, x, 40.0));
    }
    let centers = [(140.0, 10.0), (140.0, 30.0)];
    let (groups, _, _) = build_grid_from_lines(&lines, &[], &centers, &ruled_grid_config());
    assert_eq!(groups.len(), 1, "text column joins both ruled sides: {groups:?}");
    let IntersectionTableGroup {
        cells,
        xs,
        ys,
        num_cols,
    } = &groups[0];
    assert_eq!(cells.len(), 6);
    assert_eq!(xs, &[0.0, 40.0, 240.0, 280.0]);
    assert_eq!(ys, &[0.0, 20.0, 40.0]);
    assert_eq!(*num_cols, 3);

    let (split, _, _) = build_grid_from_lines(&lines, &[], &[], &ruled_grid_config());
    assert!(
        split.iter().all(|group| group
            .cells
            .iter()
            .all(|cell| cell.x2 - cell.x1 <= MAX_UNRULED_CELL_X_GAP)),
        "without text no group may span the gutter: {split:?}"
    );
}

/// Companion to the split: one H rule that runs across the gap bounds a continuous row, so
/// the two vertical groups are one ruled band (a shared banded table) and stay one cluster.
#[test]
fn a_bridging_horizontal_rule_keeps_an_x_gap_in_one_cluster() {
    let edge = |coord, start, end| Edge { coord, start, end };
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 40.0, y: 0.0 },
        Intersection { x: 240.0, y: 0.0 },
        Intersection { x: 280.0, y: 0.0 },
        Intersection { x: 0.0, y: 20.0 },
        Intersection { x: 40.0, y: 20.0 },
        Intersection { x: 240.0, y: 20.0 },
        Intersection { x: 280.0, y: 20.0 },
    ];
    // Both the top and bottom rules run the full width. ~keep
    let h_edges = [edge(0.0, 0.0, 280.0), edge(20.0, 0.0, 280.0)];
    let v_edges = [
        edge(0.0, 0.0, 20.0),
        edge(40.0, 0.0, 20.0),
        edge(240.0, 0.0, 20.0),
        edge(280.0, 0.0, 20.0),
    ];

    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[]);
    assert!(
        cells.iter().any(|cell| cell.x2 - cell.x1 > MAX_UNRULED_CELL_X_GAP),
        "a rule across the gap must still license the wide cell, got: {cells:?}"
    );
    assert_eq!(
        group_cells_into_tables(&cells).len(),
        1,
        "a bridged band must stay one cell cluster, got: {cells:?}"
    );
}

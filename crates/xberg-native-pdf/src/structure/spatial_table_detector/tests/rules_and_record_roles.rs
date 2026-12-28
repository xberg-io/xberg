use super::*;

/// The threshold itself: a gap wider than an ordinary column but narrower than
/// `MAX_UNRULED_CELL_X_GAP` is rule-slop, not two grids, so it stays one cluster.
#[test]
fn an_x_gap_under_the_threshold_keeps_side_by_side_groups_in_one_cluster() {
    let edge = |coord, start, end| Edge { coord, start, end };
    let near_gap = MAX_UNRULED_CELL_X_GAP - 10.0;
    let right_x = 50.0 + near_gap;
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 50.0, y: 0.0 },
        Intersection { x: right_x, y: 0.0 },
        Intersection {
            x: right_x + 50.0,
            y: 0.0,
        },
        Intersection { x: 0.0, y: 20.0 },
        Intersection { x: 50.0, y: 20.0 },
        Intersection { x: right_x, y: 20.0 },
        Intersection {
            x: right_x + 50.0,
            y: 20.0,
        },
    ];
    let h_edges = [
        edge(0.0, 0.0, 50.0),
        edge(0.0, right_x, right_x + 50.0),
        edge(20.0, 0.0, 50.0),
        edge(20.0, right_x, right_x + 50.0),
    ];
    let v_edges = [
        edge(0.0, 0.0, 20.0),
        edge(50.0, 0.0, 20.0),
        edge(right_x, 0.0, 20.0),
        edge(right_x + 50.0, 0.0, 20.0),
    ];

    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[]);
    assert!(
        cells
            .iter()
            .any(|cell| (cell.x1 - 50.0).abs() <= SNAP_TOL && (cell.x2 - right_x).abs() <= SNAP_TOL),
        "a near gap must stay a cell, got: {cells:?}"
    );
    assert_eq!(
        group_cells_into_tables(&cells).len(),
        1,
        "a near gap must not split the grid into two clusters, got: {cells:?}"
    );
}

/// Zebra shading: fill-only rectangles on rows 0, 2 and 4 plus two full-height rules between
/// column groups. Rows 1 and 3 have no side edge at the table's outer x (only the shaded
/// neighbours' fill sides reach it), but the rules run through them, so they are rows of the
/// grid and must keep their outer cells.
#[test]
fn zebra_unshaded_rows_keep_their_outer_cells() {
    let mut lines: Vec<crate::elements::PathContent> = [0.0, 40.0, 80.0]
        .into_iter()
        .map(|y| make_rect_path(10.0, y, 150.0, 20.0))
        .collect();
    lines.push(make_v_line(60.0, 0.0, 100.0));
    lines.push(make_v_line(110.0, 0.0, 100.0));
    let mut spans = Vec::new();
    for row in 0..5 {
        let y = 85.0 - row as f32 * 20.0;
        spans.push(create_test_span(&format!("L{row}"), 12.0, y, 8.0, 10.0));
        spans.push(create_test_span(&format!("M{row}"), 70.0, y, 8.0, 10.0));
        spans.push(create_test_span(&format!("R{row}"), 120.0, y, 8.0, 10.0));
    }
    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_from_intersections(&spans, &lines, &config);

    assert_eq!(tables.len(), 1, "got: {tables:?}");
    let texts: Vec<Vec<&str>> = tables[0]
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.trim()).collect())
        .collect();
    for row in 0..5 {
        let want = [format!("L{row}"), format!("M{row}"), format!("R{row}")];
        assert!(
            texts.iter().any(|cells| cells == &want),
            "row {row} must keep all three cells, got: {texts:?}"
        );
    }
}

#[test]
fn cell_with_undrawn_sides_forms_when_a_rule_runs_through_its_band() {
    let edge = |coord, start, end| Edge { coord, start, end };
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 50.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 20.0 },
        Intersection { x: 50.0, y: 20.0 },
        Intersection { x: 100.0, y: 20.0 },
    ];
    let h_edges = [edge(0.0, 0.0, 100.0), edge(20.0, 0.0, 100.0)];
    // The outer sides only reach the band's corners from the rows above and below. ~keep
    let v_edges = [
        edge(0.0, -20.0, 0.0),
        edge(0.0, 20.0, 40.0),
        edge(100.0, -20.0, 0.0),
        edge(100.0, 20.0, 40.0),
        edge(50.0, -20.0, 40.0),
    ];
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[]);
    assert_eq!(cells.len(), 2, "got: {cells:?}");
}

/// A full-width section row: the inner column rule stops at the row, and only the row's own
/// outer rules span it.
#[test]
fn cell_with_an_undrawn_side_forms_when_rules_close_both_ends_of_its_band() {
    let edge = |coord, start, end| Edge { coord, start, end };
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 50.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 20.0 },
        Intersection { x: 50.0, y: 20.0 },
        Intersection { x: 100.0, y: 20.0 },
    ];
    let h_edges = [edge(0.0, 0.0, 100.0), edge(20.0, 0.0, 100.0)];
    let v_edges = [
        edge(0.0, -20.0, 40.0),
        edge(100.0, -20.0, 40.0),
        edge(50.0, -20.0, 0.0),
        edge(50.0, 20.0, 40.0),
    ];
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[]);
    assert_eq!(cells.len(), 2, "got: {cells:?}");
}

#[test]
fn cell_with_undrawn_sides_ignores_a_rule_at_or_past_the_ends_of_its_h_rules() {
    let edge = |coord, start, end| Edge { coord, start, end };
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 40.0 },
        Intersection { x: 100.0, y: 40.0 },
    ];
    let h_edges = [edge(0.0, 0.0, 100.0), edge(40.0, 0.0, 100.0)];
    // Both rules span the gap without crossing it: an enclosing table's column rule 2.5pt
    // outside the H rules' left end (within SNAP_TOL), and a page frame at x=150. ~keep
    let v_edges = [
        edge(0.0, -20.0, 0.0),
        edge(0.0, 40.0, 60.0),
        edge(100.0, -20.0, 0.0),
        edge(100.0, 40.0, 60.0),
        edge(-2.5, -100.0, 200.0),
        edge(150.0, -100.0, 200.0),
    ];
    let cells = build_cells_from_intersections(&pts, &h_edges, &v_edges, &[]);
    assert!(cells.is_empty(), "got: {cells:?}");
}

#[test]
fn test_intersection_rect_decomposition() {
    let lines = vec![crate::elements::PathContent::rect(10.0, 10.0, 100.0, 50.0)];
    let (h, v) = extract_edges(&lines);
    assert_eq!(h.len(), 2, "Rectangle should produce 2 horizontal edges");
    assert_eq!(v.len(), 2, "Rectangle should produce 2 vertical edges");
}

#[test]
fn test_intersection_3x3_grid_produces_4_cells() {
    let pts = vec![
        Intersection { x: 0.0, y: 0.0 },
        Intersection { x: 50.0, y: 0.0 },
        Intersection { x: 100.0, y: 0.0 },
        Intersection { x: 0.0, y: 50.0 },
        Intersection { x: 50.0, y: 50.0 },
        Intersection { x: 100.0, y: 50.0 },
        Intersection { x: 0.0, y: 100.0 },
        Intersection { x: 50.0, y: 100.0 },
        Intersection { x: 100.0, y: 100.0 },
    ];
    // Real drawn V edges spanning the full grid height at every column. ~keep
    let v_edges = [
        Edge {
            coord: 0.0,
            start: 0.0,
            end: 100.0,
        },
        Edge {
            coord: 50.0,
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
    assert_eq!(cells.len(), 4, "3x3 grid should produce 4 cells");
    let groups = group_cells_into_tables(&cells);
    assert_eq!(groups.len(), 1, "All 4 cells should form 1 table");
}

#[test]
fn test_dotted_line_reconstitution() {
    // 10 short H segments at y=300, each 3pt wide, spanning x=50..350
    // Each segment is below MIN_EDGE_LEN (5pt) so would normally be discarded.
    // The reconstitution pass should merge them into one edge from x=50 to x=350. ~keep
    let mut edges: Vec<Edge> = (0..10)
        .map(|i| Edge {
            coord: 300.0,
            start: 50.0 + i as f32 * 30.0,
            end: 53.0 + i as f32 * 30.0,
        })
        .collect();

    snap_and_merge(&mut edges);

    assert_eq!(edges.len(), 1, "Dotted segments should reconstitute into 1 edge");
    assert!(
        (edges[0].coord - 300.0).abs() < 0.01,
        "Reconstituted edge should be at y=300"
    );
    assert!(
        (edges[0].start - 50.0).abs() < 0.01,
        "Reconstituted edge should start at x=50"
    );
    assert!(
        (edges[0].end - 323.0).abs() < 0.01,
        "Reconstituted edge should end at x=323"
    );
}

#[test]
fn test_dotted_line_too_few_segments_discarded() {
    // Only 2 short segments — below DOTTED_MIN_SEGMENTS threshold.
    // Should be discarded entirely (not reconstituted, not kept individually). ~keep
    let mut edges = vec![
        Edge {
            coord: 200.0,
            start: 10.0,
            end: 13.0,
        },
        Edge {
            coord: 200.0,
            start: 20.0,
            end: 23.0,
        },
    ];
    snap_and_merge(&mut edges);
    assert!(
        edges.is_empty(),
        "Two short segments should not be reconstituted or kept"
    );
}

#[test]
fn test_dotted_line_narrow_span_discarded() {
    // 5 short segments at same coord but total span < DOTTED_MIN_SPAN (50pt).
    // Gaps between segments are > JOIN_TOL (3pt) so they won't be joined. ~keep
    let mut edges: Vec<Edge> = (0..5)
        .map(|i| Edge {
            coord: 400.0,
            start: 10.0 + i as f32 * 8.0,
            end: 13.0 + i as f32 * 8.0,
        })
        .collect();
    snap_and_merge(&mut edges);
    assert!(
        edges.is_empty(),
        "Short segments with narrow total span should be discarded"
    );
}

#[test]
fn test_dotted_line_mixed_with_long_edges() {
    let mut edges = vec![Edge {
        coord: 100.0,
        start: 0.0,
        end: 200.0,
    }];
    for i in 0..10 {
        edges.push(Edge {
            coord: 300.0,
            start: 50.0 + i as f32 * 30.0,
            end: 53.0 + i as f32 * 30.0,
        });
    }
    snap_and_merge(&mut edges);
    assert_eq!(edges.len(), 2, "Long edge + reconstituted dotted line = 2 edges");
}

#[test]
fn test_join_chain_of_short_segments() {
    let mut edges: Vec<Edge> = (0..10)
        .map(|i| Edge {
            coord: 100.0,
            start: i as f32 * 25.0,
            end: (i + 1) as f32 * 25.0,
        })
        .collect();

    snap_and_merge(&mut edges);

    assert_eq!(edges.len(), 1, "Chain of 10 touching H segments should join into 1");
    assert!((edges[0].start - 0.0).abs() < 0.01, "Joined edge should start at 0");
    assert!((edges[0].end - 250.0).abs() < 0.01, "Joined edge should end at 250");
}

#[test]
fn test_join_tiny_vertical_segments() {
    let mut edges: Vec<Edge> = (0..10)
        .map(|i| Edge {
            coord: 50.0,
            start: i as f32 * 6.0,
            end: (i + 1) as f32 * 6.0,
        })
        .collect();

    snap_and_merge(&mut edges);

    assert_eq!(edges.len(), 1, "Chain of 10 touching V segments should join into 1");
    assert!((edges[0].start - 0.0).abs() < 0.01, "Joined edge should start at 0");
    assert!((edges[0].end - 60.0).abs() < 0.01, "Joined edge should end at 60");
}

#[test]
fn test_join_segments_with_slightly_different_coords() {
    // Segments at very close but not identical coords (within SNAP_TOL)
    // should snap to the same coord and then join. ~keep
    let mut edges = vec![
        Edge {
            coord: 87.4,
            start: 36.0,
            end: 117.0,
        },
        Edge {
            coord: 87.41,
            start: 117.0,
            end: 143.0,
        },
        Edge {
            coord: 87.39,
            start: 143.0,
            end: 170.0,
        },
    ];

    snap_and_merge(&mut edges);

    assert_eq!(edges.len(), 1, "Segments at near-identical coords should snap and join");
    assert!((edges[0].start - 36.0).abs() < 0.01, "Joined edge should start at 36");
    assert!((edges[0].end - 170.0).abs() < 0.01, "Joined edge should end at 170");
}

#[test]
fn rule_families_tied_on_first_coord_emit_in_input_order() {
    // Eight side-by-side families (disjoint x-ranges, so none unify),
    // every family's first rule at the same y: `a[0].coord` ties across
    // all of them, so only the root tiebreak orders the output. Under
    // the pre-fix HashMap grouping this order was per-process hash
    // order (8! arrangements), so this assertion fails on all but the
    // seed that happens to sort. ~keep
    let edges: Vec<Edge> = (0..8)
        .flat_map(|k| {
            let x0 = 200.0 * k as f32;
            [
                Edge {
                    coord: 700.0,
                    start: x0,
                    end: x0 + 150.0,
                },
                Edge {
                    coord: 600.0,
                    start: x0,
                    end: x0 + 150.0,
                },
            ]
        })
        .collect();
    let wide: Vec<&Edge> = edges.iter().collect();

    let families = x_coherent_rule_families(&wide);

    assert_eq!(families.len(), 8, "Disjoint x-ranges should stay separate families");
    for (k, family) in families.iter().enumerate() {
        assert_eq!(family.len(), 2);
        assert!(
            (family[0].coord - 700.0).abs() < 0.01,
            "First rule should be the top rule"
        );
        assert!(
            (family[0].start - 200.0 * k as f32).abs() < 0.01,
            "Tied families should emit in input order, family {k} out of place"
        );
    }
}

#[test]
fn rule_families_with_distinct_first_coords_order_by_coord() {
    // Distinct `a[0].coord` values: the coord key alone decides, so the
    // input (and root) order must NOT leak through — the family given
    // second sorts first because its top rule has the smaller y. ~keep
    let edges = [
        Edge {
            coord: 500.0,
            start: 0.0,
            end: 150.0,
        },
        Edge {
            coord: 400.0,
            start: 0.0,
            end: 150.0,
        },
        Edge {
            coord: 300.0,
            start: 300.0,
            end: 450.0,
        },
        Edge {
            coord: 200.0,
            start: 300.0,
            end: 450.0,
        },
    ];
    let wide: Vec<&Edge> = edges.iter().collect();

    let families = x_coherent_rule_families(&wide);

    assert_eq!(families.len(), 2);
    assert!((families[0][0].coord - 300.0).abs() < 0.01);
    assert!((families[1][0].coord - 500.0).abs() < 0.01);
}

#[test]
fn test_hybrid_line_cols_text_rows() {
    // V lines at x=50, 200, 400 (2 columns) spanning y=100..300
    // H lines at y=100 and y=300 only (top and bottom, NO middle rows)
    // This creates a single intersection-based row, but text lives at 3 Y positions. ~keep
    let lines = vec![
        make_h_line(50.0, 100.0, 350.0),
        make_h_line(50.0, 300.0, 350.0),
        make_v_line(50.0, 100.0, 200.0),
        make_v_line(200.0, 100.0, 200.0),
        make_v_line(400.0, 100.0, 200.0),
    ];
    let spans = vec![
        create_test_span("A", 60.0, 265.0, 20.0, 10.0),
        create_test_span("B", 210.0, 265.0, 20.0, 10.0),
        create_test_span("C", 60.0, 205.0, 20.0, 10.0),
        create_test_span("D", 210.0, 205.0, 20.0, 10.0),
        create_test_span("E", 60.0, 145.0, 20.0, 10.0),
        create_test_span("F", 210.0, 145.0, 20.0, 10.0),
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
    assert_eq!(
        table.rows.len(),
        3,
        "Should have 3 rows (split from text Y positions), got {}",
        table.rows.len()
    );
    assert_eq!(table.col_count, 2, "Should have 2 columns");

    // Rows sorted top-to-bottom (descending Y in PDF coords). ~keep
    let r0: Vec<&str> = table.rows[0].cells.iter().map(|c| c.text.as_str()).collect();
    let r1: Vec<&str> = table.rows[1].cells.iter().map(|c| c.text.as_str()).collect();
    let r2: Vec<&str> = table.rows[2].cells.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(r0, vec!["A", "B"], "Top row should be A, B");
    assert_eq!(r1, vec!["C", "D"], "Middle row should be C, D");
    assert_eq!(r2, vec!["E", "F"], "Bottom row should be E, F");
}

fn plain_cell(text: &str) -> TableCell {
    TableCell {
        text: text.to_string(),
        spans: Vec::new(),
        colspan: 1,
        rowspan: 1,
        mcids: Vec::new(),
        bbox: None,
        is_header: false,
    }
}

/// A cell of runs `(text, x)` on the line at `y`, six points per character.
fn cell_of_runs(runs: &[(&str, f32)], y: f32) -> TableCell {
    TableCell {
        spans: runs
            .iter()
            .map(|&(text, x)| create_test_span(text, x, y, 6.0 * text.len() as f32, 12.0))
            .collect(),
        ..plain_cell(&runs.iter().map(|run| run.0).collect::<Vec<_>>().join(" "))
    }
}

fn plain_row(cells: Vec<TableCell>) -> TableRow {
    TableRow {
        cells,
        is_header: false,
    }
}

fn row_texts(rows: &[TableRow]) -> Vec<Vec<&str>> {
    rows.iter()
        .map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect())
        .collect()
}

#[test]
fn test_strip_form_numbering_artifacts() {
    let mut rows = vec![
        plain_row(vec![
            cell_of_runs(&[("1", 10.0), ("Wages", 36.0)], 100.0),
            cell_of_runs(&[("1", 200.0), ("$14.60", 236.0)], 100.0),
            cell_of_runs(&[("5", 320.0)], 100.0),
            cell_of_runs(&[("1", 400.0), ("9", 440.0)], 100.0),
            cell_of_runs(&[("1", 500.0)], 100.0),
        ]),
        plain_row(vec![
            cell_of_runs(&[("2", 10.0), ("Tips", 36.0)], 84.0),
            cell_of_runs(&[("2", 200.0), ("$3.00", 236.0)], 84.0),
            cell_of_runs(&[("7", 320.0)], 84.0),
            cell_of_runs(&[("2", 400.0), ("8", 440.0)], 84.0),
            cell_of_runs(&[("2", 500.0)], 84.0),
        ]),
    ];

    strip_form_numbering_artifacts(&mut rows);

    assert_eq!(
        row_texts(&rows),
        [
            vec!["Wages", "$14.60", "5", "9", ""],
            vec!["Tips", "$3.00", "7", "8", ""]
        ]
    );
    assert_eq!(
        rows[0].cells[0].spans.len(),
        1,
        "the number's span leaves with its text"
    );
    let span_texts = |row: &TableRow| -> Vec<String> {
        row.cells
            .iter()
            .map(|cell| {
                let texts: Vec<&str> = cell.spans.iter().map(|span| span.text.as_str()).collect();
                texts.join("+")
            })
            .collect()
    };
    assert_eq!(span_texts(&rows[0]), ["Wages", "$14.60", "5", "9", ""]);
    assert_eq!(span_texts(&rows[1]), ["Tips", "$3.00", "7", "8", ""]);
}

#[test]
fn test_digits_and_nil_markers_are_kept() {
    let mut rows = vec![
        plain_row(vec![plain_cell("5"), plain_cell("")]),
        plain_row(vec![plain_cell("4 2024"), plain_cell("2 50 000")]),
        plain_row(vec![plain_cell("1 $14.60"), plain_cell("1")]),
        plain_row(vec![plain_cell("Interest"), plain_cell("-")]),
        plain_row(vec![
            cell_of_runs(&[("Input", 10.0)], 100.0),
            cell_of_runs(&[("2", 100.0), ("5.5", 140.0)], 100.0),
        ]),
    ];

    strip_form_numbering_artifacts(&mut rows);

    assert_eq!(
        row_texts(&rows),
        [
            vec!["5", ""],
            vec!["4 2024", "2 50 000"],
            vec!["1 $14.60", "1"],
            vec!["Interest", "-"],
            vec!["Input", "2 5.5"],
        ]
    );
}

#[test]
fn test_strip_dash_separator_cells() {
    // T5 summary table: "------" appears as a decorative line separator
    // in a cell. After stripping, that cell should be empty. ~keep
    use crate::structure::table_extractor::{TableCell, TableRow};

    let make_cell = |text: &str| TableCell {
        text: text.to_string(),
        spans: Vec::new(),
        colspan: 1,
        rowspan: 1,
        mcids: Vec::new(),
        bbox: None,
        is_header: false,
    };

    let mut rows = vec![
        TableRow {
            cells: vec![make_cell("------"), make_cell("Total"), make_cell("$500.00")],
            is_header: false,
        },
        TableRow {
            cells: vec![make_cell("____"), make_cell("Subtotal"), make_cell("$200.00")],
            is_header: false,
        },
        TableRow {
            cells: vec![make_cell("--__--"), make_cell("Tax"), make_cell("$10.00")],
            is_header: false,
        },
        TableRow {
            cells: vec![make_cell("------"), make_cell("---"), make_cell("------")],
            is_header: false,
        },
        TableRow {
            cells: vec![make_cell("2025-01-01"), make_cell("Payment"), make_cell("$100.00")],
            is_header: false,
        },
    ];

    strip_form_numbering_artifacts(&mut rows);

    assert_eq!(rows[0].cells[0].text.trim(), "", "Dash-only cell should be cleared");
    assert_eq!(rows[0].cells[1].text, "Total");
    assert_eq!(rows[0].cells[2].text, "$500.00");

    assert_eq!(
        rows[1].cells[0].text.trim(),
        "",
        "Underscore-only cell should be cleared"
    );

    assert_eq!(
        rows[2].cells[0].text.trim(),
        "",
        "Mixed dash/underscore cell should be cleared"
    );

    assert_eq!(
        rows.len(),
        4,
        "a row of nothing but rules is removed, not left as a separator"
    );
    assert_eq!(rows[3].cells[0].text, "2025-01-01");
}

#[test]
fn test_separate_small_and_large_table_clusters() {
    let lines = vec![
        make_rect_path(409.0, 83.0, 125.0, 0.5),
        make_rect_path(409.0, 142.0, 125.0, 0.5),
        make_rect_path(409.0, 71.0, 0.5, 72.0),
        make_rect_path(534.0, 71.0, 0.5, 72.0),
        make_rect_path(22.0, 150.0, 567.0, 0.5),
        make_rect_path(22.0, 553.0, 567.0, 0.5),
        make_rect_path(22.0, 150.0, 0.5, 403.0),
        make_rect_path(490.0, 150.0, 0.5, 403.0),
        make_rect_path(589.0, 150.0, 0.5, 403.0),
    ];

    let config = TableDetectionConfig::default();
    let clusters = group_lines_into_clusters(&lines, &config);
    assert!(
        clusters.len() >= 2,
        "Expected at least 2 clusters (header table + main table), got {}",
        clusters.len()
    );

    for cluster in &clusters {
        let mut has_header_vline = false;
        let mut has_main_vline = false;
        for &idx in &cluster.lines {
            let bbox = &lines[idx].bbox;
            if bbox.width.abs() < 2.0 && bbox.height.abs() > 5.0 {
                let y_max = bbox.y + bbox.height;
                if y_max < 145.0 {
                    has_header_vline = true;
                }
                if bbox.y >= 149.0 {
                    has_main_vline = true;
                }
            }
        }
        assert!(
            !(has_header_vline && has_main_vline),
            "A single cluster should not contain both header V-lines (y<145) and main V-lines (y>149)"
        );
    }
}

/// (C) A ruled 3-column grid whose header text row sits just ABOVE the top
/// ruling (unruled header). Its three labels align to the three detected
/// columns and span the table width, so the row must be pulled in as the
/// table's header (cells preserved, not merged, marked as header).
#[test]
fn test_ws03b_header_row_above_included() {
    let lines = vec![
        make_h_line(100.0, 560.0, 300.0),
        make_h_line(100.0, 530.0, 300.0),
        make_h_line(100.0, 500.0, 300.0),
        make_v_line(100.0, 500.0, 60.0),
        make_v_line(200.0, 500.0, 60.0),
        make_v_line(300.0, 500.0, 60.0),
        make_v_line(400.0, 500.0, 60.0),
    ];
    let spans = vec![
        create_test_span("Name", 140.0, 568.0, 20.0, 10.0),
        create_test_span("Age", 240.0, 568.0, 20.0, 10.0),
        create_test_span("City", 340.0, 568.0, 20.0, 10.0),
        create_test_span("Ann", 145.0, 545.0, 10.0, 10.0),
        create_test_span("30", 245.0, 545.0, 10.0, 10.0),
        create_test_span("NYC", 345.0, 545.0, 10.0, 10.0),
        create_test_span("Bob", 145.0, 515.0, 10.0, 10.0),
        create_test_span("41", 245.0, 515.0, 10.0, 10.0),
        create_test_span("LA", 345.0, 515.0, 10.0, 10.0),
    ];
    let config = TableDetectionConfig::default();
    let clusters = group_lines_into_clusters(&lines, &config);
    assert_eq!(clusters.len(), 1, "single ruled grid → one cluster");
    let tables = detect_tables_in_cluster(&spans, &lines, &clusters[0], &config);
    assert_eq!(tables.len(), 1, "one table expected");
    let table = &tables[0];
    assert_eq!(
        table.rows.len(),
        3,
        "header row above the top ruling must be included (2 body + 1 header)"
    );
    assert!(table.has_header, "table must be flagged as having a header");
    assert!(table.rows[0].is_header, "row 0 must be the header row");
    let header_text: String = table.rows[0]
        .cells
        .iter()
        .map(|c| c.text.trim())
        .collect::<Vec<_>>()
        .join("|");
    for label in ["Name", "Age", "City"] {
        assert!(
            header_text.contains(label),
            "header row must contain {label:?}, got {header_text:?}"
        );
    }
}

/// (C-negative) Unrelated text above the same grid at an x OUTSIDE the column
/// extent does NOT align to any column, so no header row is added and the
/// stray text is left out of the table (table unchanged: 2 body rows only).
#[test]
fn test_ws03b_unaligned_text_above_not_header() {
    let lines = vec![
        make_h_line(100.0, 560.0, 300.0),
        make_h_line(100.0, 530.0, 300.0),
        make_h_line(100.0, 500.0, 300.0),
        make_v_line(100.0, 500.0, 60.0),
        make_v_line(200.0, 500.0, 60.0),
        make_v_line(300.0, 500.0, 60.0),
        make_v_line(400.0, 500.0, 60.0),
    ];
    let spans = vec![
        create_test_span("Table", 520.0, 568.0, 20.0, 10.0),
        create_test_span("caption", 560.0, 568.0, 40.0, 10.0),
        create_test_span("Ann", 145.0, 545.0, 10.0, 10.0),
        create_test_span("30", 245.0, 545.0, 10.0, 10.0),
        create_test_span("NYC", 345.0, 545.0, 10.0, 10.0),
        create_test_span("Bob", 145.0, 515.0, 10.0, 10.0),
        create_test_span("41", 245.0, 515.0, 10.0, 10.0),
        create_test_span("LA", 345.0, 515.0, 10.0, 10.0),
    ];
    let config = TableDetectionConfig::default();

    let mut row_ys = vec![560.0_f32, 530.0, 500.0];
    row_ys.sort_by(|a, b| crate::utils::safe_float_cmp(*b, *a));
    let col_xs = vec![100.0_f32, 200.0, 300.0, 400.0];
    assert!(
        detect_header_row_above(&spans, &row_ys, &col_xs).is_none(),
        "text outside the column extent must not be treated as a header row"
    );

    let clusters = group_lines_into_clusters(&lines, &config);
    let tables = detect_tables_in_cluster(&spans, &lines, &clusters[0], &config);
    assert_eq!(tables.len(), 1);
    assert_eq!(
        tables[0].rows.len(),
        2,
        "no header row must be added for unaligned text above the grid"
    );
    let all_text: String = tables[0]
        .rows
        .iter()
        .flat_map(|r| r.cells.iter())
        .map(|c| c.text.clone())
        .collect();
    assert!(
        !all_text.contains("caption"),
        "unaligned caption text must stay out of the table, got {all_text:?}"
    );
}

#[test]
fn fully_ruled_decimal_records_are_body_rows() {
    let rows = [
        ["Year", "Code", "BI", "PD", "MP"],
        ["1998", "AB", "0.924", "0.863", "0.985"],
        ["1999", "AB", "0.930", "0.888", "0.988"],
        ["2000", "AB", "0.937", "0.906", "1.001"],
    ];
    assert_eq!(
        ruled_record_header_roles(&rows, None, HeaderPaint::Plain, RIGHT_ALIGNED_DECIMAL_INK, true, None),
        [true, false, false, false]
    );
    assert_eq!(
        ruled_record_header_roles(
            &rows,
            Some(1),
            HeaderPaint::Plain,
            RIGHT_ALIGNED_DECIMAL_INK,
            true,
            None
        ),
        [true, false, false, false]
    );
}

#[test]
fn emphasized_divider_does_not_promote_a_recurring_text_labeled_record() {
    let mut rows = [
        ["Measure", "Statistic", "North", "South", "West"],
        ["Latency", "p95", "0.924", "0.863", "0.985"],
        ["Latency", "p99", "0.930", "0.888", "0.988"],
        ["Latency", "max", "0.937", "0.906", "1.001"],
    ];
    assert_eq!(
        ruled_record_header_roles(
            &rows,
            Some(1),
            HeaderPaint::Plain,
            RIGHT_ALIGNED_DECIMAL_INK,
            true,
            None
        ),
        [true, false, false, false]
    );
    rows[1][0] = "Throughput";
    assert_eq!(
        ruled_record_header_roles(
            &rows,
            Some(1),
            HeaderPaint::Plain,
            RIGHT_ALIGNED_DECIMAL_INK,
            true,
            None
        ),
        [true, false, false, false]
    );
}

#[test]
fn ruled_numeric_leaf_labels_keep_a_second_header_row() {
    let rows = [
        ["Group", "Code", "North", "South", "West"],
        ["Year", "Type", "2022", "2023", "2024"],
        ["1998", "AB", "0.924", "0.863", "0.985"],
        ["1999", "AB", "0.930", "0.888", "0.988"],
        ["2000", "AB", "0.937", "0.906", "1.001"],
    ];
    assert_eq!(
        ruled_record_header_roles(&rows, None, HeaderPaint::Plain, RIGHT_ALIGNED_DECIMAL_INK, true, None),
        [true, true, false, false, false]
    );
}

#[test]
fn ruled_decimal_leaf_labels_keep_an_independently_separated_header_row() {
    let mut rows = [
        ["Group", "Code", "Rates", "", "West"],
        ["Version", "Build", "1.0", "1.1", "2.0"],
        ["Latency", "p95", "0.924", "0.863", "0.985"],
        ["Latency", "p99", "0.930", "0.888", "0.988"],
        ["Latency", "max", "0.937", "0.906", "1.001"],
    ];
    assert_eq!(
        ruled_record_header_roles(&rows, Some(1), HeaderPaint::ShadedGroup, CENTERED_LABEL_INK, true, None),
        [true, true, false, false, false]
    );
    assert_eq!(
        ruled_record_header_roles(&rows, None, HeaderPaint::ShadedGroup, CENTERED_LABEL_INK, true, None),
        [true, true, false, false, false]
    );
    rows[3][0] = "Throughput";
    assert_eq!(
        ruled_record_header_roles(&rows, Some(1), HeaderPaint::ShadedGroup, CENTERED_LABEL_INK, true, None),
        [true, true, false, false, false]
    );
    rows[0] = ["Group", "Code", "North", "South", "West"];
    assert_eq!(
        ruled_record_header_roles(&rows, None, HeaderPaint::Plain, CENTERED_LABEL_INK, true, None),
        [true, false, false, false, false]
    );
    assert_eq!(
        ruled_record_header_roles(&rows, Some(1), HeaderPaint::Shaded, CENTERED_LABEL_INK, true, None),
        [true, true, false, false, false]
    );
    assert_eq!(
        ruled_record_header_roles(
            &rows,
            Some(1),
            HeaderPaint::Shaded,
            RIGHT_ALIGNED_DECIMAL_INK,
            true,
            None
        ),
        [true, false, false, false, false]
    );
}

#[test]
fn painted_centered_decimal_header_keeps_the_only_record_in_the_body() {
    let rows = [
        ["Group", "Code", "Rates", "", "West"],
        ["Version", "Build", "1.0", "1.1", "2.0"],
        ["Latency", "p95", "0.924", "0.863", "0.985"],
    ];
    assert_eq!(
        ruled_record_header_roles(&rows, None, HeaderPaint::ShadedGroup, CENTERED_LABEL_INK, true, None),
        [true, true, false]
    );
}

#[test]
fn centered_decimal_record_below_a_spanning_group_remains_body() {
    let mut rows = [
        ["Group", "Code", "Rates", "", "West"],
        ["Latency", "p50", "0.9", "0.8", "0.9"],
        ["Latency", "p95", "0.924", "0.863", "0.985"],
        ["Latency", "p99", "0.930", "0.888", "0.988"],
    ];
    for stub in ["Latency", "Throughput"] {
        rows[1][0] = stub;
        for rule in [None, Some(1)] {
            assert_eq!(
                ruled_record_header_roles(&rows, rule, HeaderPaint::Grouped, CENTERED_LABEL_INK, true, None),
                [true, false, false, false],
                "{stub}, emphasized rule {rule:?}"
            );
            rows[1][1] = "Median";
            assert_eq!(
                ruled_record_header_roles(&rows, rule, HeaderPaint::BoldGroup, CENTERED_LABEL_INK, true, None),
                [true, false, false, false],
                "bold Median, emphasized rule {rule:?}"
            );
            rows[1][1] = "p50";
        }
    }
}

#[test]
fn grouped_rates_with_an_emphasized_first_record_keep_it_in_the_body() {
    assert_grouped_rates_record_roles(RIGHT_ALIGNED_DECIMAL_INK, true);
}

#[test]
fn wide_decimal_record_sharing_right_edge_is_body() {
    assert_grouped_rates_record_roles([(4.0, 44.0), (28.0, 20.0)], true);
}

#[test]
fn decimal_record_sharing_left_edge_is_body() {
    assert_grouped_rates_record_roles([(15.0, 20.0), (15.0, 33.0)], true);
}

#[test]
fn decimal_record_spanning_column_width_is_body() {
    assert_grouped_rates_record_roles([(-1.0, 52.0), (28.0, 20.0)], true);
}

#[test]
fn wide_raw_decimal_with_split_cell_text_is_body() {
    assert_grouped_rates_record_roles([(4.0, 44.0), (28.0, 20.0)], false);
}

#[test]
fn decimal_aligned_records_remain_body_despite_different_ink_edges() {
    let rows = [
        ["Group", "Code", "North", "South", "West"],
        ["Latency", "p50", "123.4", "123.4", "123.4"],
        ["Latency", "p95", "1.23456", "1.23456", "1.23456"],
        ["Latency", "p99", "1.34567", "1.34567", "1.34567"],
    ];
    assert_eq!(
        ruled_record_header_roles(
            &rows,
            Some(1),
            HeaderPaint::Plain,
            [(13.0, 20.0), (21.0, 28.0)],
            true,
            Some(25.0)
        ),
        [true, false, false, false]
    );
}

#[test]
fn test_text_edge_columns_form_layout() {
    // Simulate a form layout: text aligns to specific X positions across
    // many rows, but each row may only use a subset of columns.
    //
    // Column 1 (employer info):  left edge ~48
    // Column 2 (box codes):      left edge ~210
    // Column 3 (values):         left edge ~382
    // Column 4 (values):         left edge ~516
    //
    // We place 5+ spans at each column's X across different Y rows. ~keep

    let mut spans = Vec::new();
    let col_xs = [48.0_f32, 210.0, 382.0, 516.0];
    let row_ys = [700.0_f32, 680.0, 660.0, 640.0, 620.0, 600.0];

    for &cx in &col_xs {
        for &ry in &row_ys {
            spans.push(create_test_span("val", cx, ry, 40.0, 10.0));
        }
    }

    // Add some "noise" spans that only appear in 1-2 rows (should NOT
    // create extra columns). ~keep
    spans.push(create_test_span("noise", 130.0, 700.0, 20.0, 10.0));
    spans.push(create_test_span("noise", 132.0, 680.0, 20.0, 10.0));

    let config = TableDetectionConfig::default();
    let columns = detect_text_edge_columns(&spans, &config);

    // We expect roughly 4 column clusters (one per alignment edge),
    // possibly a few more for right-edges that also recur, but definitely
    // not 8+ as greedy clustering would produce. ~keep
    assert!(
        columns.len() >= 3 && columns.len() <= 6,
        "Expected 3-6 text-edge columns, got {}",
        columns.len()
    );

    let centres: Vec<f32> = columns.iter().map(|c| c.x_center).collect();
    for &expected_x in &col_xs {
        assert!(
            centres
                .iter()
                .any(|&cx| (cx - expected_x).abs() < config.column_tolerance
                    || (cx - (expected_x + 40.0)).abs() < config.column_tolerance),
            "Expected a column near x={expected_x} (or its right edge), centres={centres:?}"
        );
    }
}

#[test]
fn test_text_edge_columns_noise_filtered() {
    let spans = vec![
        // Only 1 span at x=100 — below the min_row_count=3 threshold ~keep
        create_test_span("a", 100.0, 500.0, 30.0, 10.0),
        create_test_span("c", 300.0, 500.0, 30.0, 10.0),
        create_test_span("d", 300.0, 480.0, 30.0, 10.0),
        create_test_span("e", 300.0, 460.0, 30.0, 10.0),
        create_test_span("f", 300.0, 440.0, 30.0, 10.0),
    ];

    let config = TableDetectionConfig::default();
    let columns = detect_text_edge_columns(&spans, &config);

    assert!(!columns.is_empty(), "Should produce at least one column from x=300");
    for c in &columns {
        assert!(
            (c.x_center - 100.0).abs() > 15.0,
            "x=100 edge should have been filtered (only 1 row), but got column at {}",
            c.x_center
        );
    }
}

#[test]
fn test_text_edge_fallback_integration() {
    // When greedy detect_columns produces >6 columns, detect_tables_from_spans
    // should fall back to text-edge detection and produce fewer columns.
    //
    // Build a layout with 4 true alignment columns but noisy X offsets
    // that cause greedy clustering (tolerance=15) to split them. ~keep
    let mut spans = Vec::new();
    let true_cols = [50.0_f32, 200.0, 350.0, 500.0];
    let row_ys = [700.0_f32, 680.0, 660.0, 640.0, 620.0];

    for (ci, &cx) in true_cols.iter().enumerate() {
        for (ri, &ry) in row_ys.iter().enumerate() {
            // Add slight jitter that stays within snap_tolerance but could
            // push greedy clustering into creating extra columns when
            // combined with different-width spans. ~keep
            let jitter = ((ci + ri) % 3) as f32 * 2.0;
            spans.push(create_test_span("v", cx + jitter, ry, 30.0, 10.0));
        }
    }

    // Also add extra scattered spans at unique X positions (each only in
    // 1 row) to bloat the greedy column count past 6. ~keep
    for i in 0..10 {
        let x = 80.0 + i as f32 * 30.0;
        spans.push(create_test_span("x", x, 700.0, 15.0, 10.0));
    }

    let config = TableDetectionConfig {
        column_tolerance: 8.0, // tight tolerance to force many greedy columns ~keep
        ..TableDetectionConfig::default()
    };

    let greedy_cols = detect_columns(&spans, config.column_tolerance, config.column_merge_threshold);
    assert!(
        greedy_cols.len() > 6,
        "Precondition: greedy should produce >6 columns, got {}",
        greedy_cols.len()
    );

    let te_cols = detect_text_edge_columns(&spans, &config);
    assert!(
        te_cols.len() < greedy_cols.len(),
        "Text-edge should produce fewer columns ({}) than greedy ({})",
        te_cols.len(),
        greedy_cols.len()
    );
}

#[test]
fn test_reject_table_with_too_many_empty_cells() {
    use crate::structure::table_extractor::{Table, TableCell, TableRow};
    let col_count = 12;
    let mut rows = Vec::new();
    let mut header = TableRow::new(true);
    for c in 0..col_count {
        header.cells.push(TableCell {
            text: if c < 3 { format!("H{c}") } else { String::new() },
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: true,
        });
    }
    rows.push(header);
    for r in 0..4 {
        let mut row = TableRow::new(false);
        for c in 0..col_count {
            row.cells.push(TableCell {
                text: if c < 2 { format!("R{r}C{c}") } else { String::new() },
                spans: Vec::new(),
                colspan: 1,
                rowspan: 1,
                mcids: vec![],
                bbox: None,
                is_header: false,
            });
        }
        rows.push(row);
    }
    let table = Table {
        rows,
        has_header: true,
        col_count,
        bbox: None,
        closed_box: false,
    };
    // 5 rows * 12 cols = 60 total, 3 + 4*2 = 11 filled, 49 empty → 81.7% empty ~keep
    assert!(
        !is_valid_table(&table),
        "Table with >60% empty cells should be rejected"
    );
}

#[test]
fn test_valid_table_passes_validation() {
    use crate::structure::table_extractor::{Table, TableCell, TableRow};
    let col_count = 3;
    let mut rows = Vec::new();
    for r in 0..4 {
        let mut row = TableRow::new(r == 0);
        for c in 0..col_count {
            row.cells.push(TableCell {
                text: format!("R{r}C{c}"),
                spans: Vec::new(),
                colspan: 1,
                rowspan: 1,
                mcids: vec![],
                bbox: None,
                is_header: r == 0,
            });
        }
        rows.push(row);
    }
    let table = Table {
        rows,
        has_header: true,
        col_count,
        bbox: None,
        closed_box: false,
    };
    assert!(is_valid_table(&table), "Well-populated table should pass validation");
}

/// Product data sheets have label/value rows that look like 2-column
/// tables to the spatial detector (key text on the left, value on
/// the right, with faint cell backgrounds). When the right-hand
/// value wraps, the detector emits a continuation row whose left
/// cell is empty — the hallmark of this false positive. Such tables
/// must be rejected so their rows remain in the flow text.
#[test]
fn test_narrow_shallow_table_rejected_as_false_positive() {
    use crate::structure::table_extractor::{Table, TableCell, TableRow};
    let col_count = 2;
    let rows_data: Vec<(&str, &str)> = vec![
        ("Temperature resistance", "adhered to aluminium, -56° C to +82° C"),
        (
            "Resistance to cleaning agents",
            "adhered to aluminium, 8 h in solution (0.5% household",
        ),
        // Wrapping continuation → empty left cell. ~keep
        ("", "cleaning agents) at room temperature and 65° C, no"),
    ];
    let mut rows = Vec::new();
    for (label, value) in &rows_data {
        let mut row = TableRow::new(false);
        row.cells.push(TableCell {
            text: label.to_string(),
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: false,
        });
        row.cells.push(TableCell {
            text: value.to_string(),
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: false,
        });
        rows.push(row);
    }
    let table = Table {
        rows,
        has_header: false,
        col_count,
        bbox: None,
        closed_box: false,
    };
    assert!(
        !is_valid_table(&table),
        "Narrow 2-column 'table' with an empty continuation cell must \
             be rejected so its rows stay in the flow text"
    );
}

/// A 2-column data table with enough filled rows is a real table
/// and must continue to pass validation. Pins the threshold so the
/// narrow-table guard does not regress genuine two-column tables.
#[test]
fn test_narrow_deep_table_still_accepted() {
    use crate::structure::table_extractor::{Table, TableCell, TableRow};
    let col_count = 2;
    let mut rows = Vec::new();
    for i in 0..6 {
        let mut row = TableRow::new(i == 0);
        row.cells.push(TableCell {
            text: format!("Key {i}"),
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: i == 0,
        });
        row.cells.push(TableCell {
            text: format!("Value {i}"),
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: i == 0,
        });
        rows.push(row);
    }
    let table = Table {
        rows,
        has_header: true,
        col_count,
        bbox: None,
        closed_box: false,
    };
    assert!(
        is_valid_table(&table),
        "A 2-col × 6-row data table should still be accepted"
    );
}

/// A sparse 2-column table with a missing value on the right is a
/// legitimate pattern (key/value lists, form layouts, "N/A" rows) and
/// must NOT match the narrow-table false-positive signature, which
/// targets empty-LEFT / filled-RIGHT continuation rows specifically.
#[test]
fn test_narrow_sparse_table_with_missing_right_value_accepted() {
    use crate::structure::table_extractor::{Table, TableCell, TableRow};
    let col_count = 2;
    let rows_data: Vec<(&str, &str)> = vec![
        ("Name", "ACME Corp"),
        ("Registration", "12345"),
        ("Fax", ""),
        ("Email", "info@example.com"),
    ];
    let mut rows = Vec::new();
    for (label, value) in &rows_data {
        let mut row = TableRow::new(false);
        row.cells.push(TableCell {
            text: label.to_string(),
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: false,
        });
        row.cells.push(TableCell {
            text: value.to_string(),
            spans: Vec::new(),
            colspan: 1,
            rowspan: 1,
            mcids: vec![],
            bbox: None,
            is_header: false,
        });
        rows.push(row);
    }
    let table = Table {
        rows,
        has_header: false,
        col_count,
        bbox: None,
        closed_box: false,
    };
    assert!(
        is_valid_table(&table),
        "A 2-col table with a missing right-hand value but no empty-left \
             continuation row must still validate"
    );
}

#[test]
fn test_text_only_tables_capped_at_max_columns() {
    let mut spans = Vec::new();
    let col_xs = [50.0_f32, 100.0, 150.0, 200.0, 250.0, 300.0, 350.0, 400.0];
    let row_ys = [700.0_f32, 680.0, 660.0, 640.0, 620.0];

    for &cx in &col_xs {
        for &ry in &row_ys {
            spans.push(create_test_span("val", cx, ry, 30.0, 10.0));
        }
    }

    // Use tight tolerance so each X position becomes its own column,
    // and cap at 6 columns via config. ~keep
    let config = TableDetectionConfig {
        column_tolerance: 5.0,
        column_merge_threshold: 8.0,
        max_table_columns: 6,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_from_spans(&spans, &config);
    assert!(
        tables.is_empty(),
        "Text-only table with 8 columns should be rejected (max_table_columns=6), got {} table(s)",
        tables.len()
    );
}

#[test]
fn test_extended_grid_when_lines_dont_cross() {
    // H-lines at y=100 and y=50 spanning full width x=0..500
    // V-lines at y=300..350 at x=0, x=100, x=200
    // These lines don't physically cross but should produce
    // a 1-row x 2-col grid via extended intersections. ~keep
    let lines = vec![
        make_h_line(0.0, 100.0, 500.0),
        make_h_line(0.0, 50.0, 500.0),
        make_v_line(0.0, 300.0, 50.0),
        make_v_line(100.0, 300.0, 50.0),
        make_v_line(200.0, 300.0, 50.0),
    ];

    let spans = vec![
        create_test_span("A", 30.0, 70.0, 20.0, 10.0),
        create_test_span("B", 130.0, 70.0, 20.0, 10.0),
    ];

    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_from_intersections(&spans, &lines, &config);
    assert!(
        !tables.is_empty(),
        "Extended grid should produce at least one table when H and V lines don't cross"
    );
    let table = &tables[0];
    assert!(
        table.col_count >= 2,
        "Extended grid table should have at least 2 columns, got {}",
        table.col_count
    );
}

#[test]
fn a_caption_just_under_the_last_rule_is_outside_the_grid() {
    let rows = [600.0, 620.0, 640.0];
    assert_eq!(grid_interval_for_extent(597.35, 595.0, 599.7, &rows), None);
    assert_eq!(grid_interval_for_extent(598.5, 595.0, 602.0, &rows), Some(0));
    assert_eq!(grid_interval_for_extent(610.0, 606.0, 614.0, &rows), Some(0));
    assert_eq!(grid_interval_for_extent(641.0, 636.0, 646.0, &rows), Some(1));
}

fn turned_span(text: &str, x: f32, y: f32, width: f32) -> TextSpan {
    let mut span = create_test_span(text, x, y, width, 10.0);
    span.rotation_degrees = 90.0;
    span
}

#[test]
fn turned_runs_in_a_cell_read_in_their_own_frame() {
    // Turned a quarter turn, the first line is the leftmost and a line reads bottom to top.
    let spans = vec![
        turned_span("second", 40.0, 100.0, 30.0),
        turned_span("words", 20.0, 120.0, 25.0),
        turned_span("Two", 20.0, 100.0, 16.0),
    ];
    assert_eq!(extract_cell_text(&[0, 1, 2], &spans), "Two words\nsecond");
}

#[test]
fn a_turned_run_is_placed_in_the_column_it_is_drawn_in() {
    let span = turned_span("Temperature", 30.0, 100.0, 60.0);
    let drawn = span.page_bbox();
    assert!((drawn.x - 20.0).abs() < 0.01, "{drawn:?}");
    assert!((drawn.width - 10.0).abs() < 0.01, "{drawn:?}");
    assert!((drawn.height - 60.0).abs() < 0.01, "{drawn:?}");
}

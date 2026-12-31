use super::*;

/// GH#1358 positive case: a ruled table whose spans are uniformly rotated
/// 90° must have its row/column axes transposed into the table's own
/// frame, not left bucketed on the page's physical top-to-bottom /
/// left-to-right axes.
///
/// Against unfixed code (`BUCKET_TABLE_GRID_IN_ROTATED_FRAME = false`,
/// or equivalently deleting the `reorient_table_to_rotated_frame` call),
/// this table comes out as the physical 2-row x 3-col grid — row 0 is
/// `["R0C0", "R0C1", "R0C2"]` and `col_count` is `3` — so the first
/// assertion (`col_count == 2`) fails with `col_count == 3`, and the
/// second (row 0 is `["R1C0", "R0C0"]`) fails with row 0 actually being
/// `["R0C0", "R0C1", "R0C2"]`.
#[test]
fn detect_tables_from_intersections_transposes_90_degree_rotated_table_grid() {
    let (lines, spans) = rotated_grid_fixture(90.0);
    let config = rotated_grid_config();

    let tables = detect_tables_from_intersections(&spans, &lines, &config);
    assert_eq!(tables.len(), 1, "expected exactly one detected table");
    let table = &tables[0];

    assert_eq!(
        table.col_count, 2,
        "a 90-degree table's 3 physical columns must become 2 table columns \
             (the physical row count), got {}",
        table.col_count
    );
    assert_eq!(
        table.rows.len(),
        3,
        "expected 3 rows after transposing 2 physical rows into 3"
    );

    let row_texts: Vec<Vec<&str>> = table
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect())
        .collect();
    assert_eq!(
        row_texts,
        vec![vec!["R1C0", "R0C0"], vec!["R1C1", "R0C1"], vec!["R1C2", "R0C2"],],
        "90-degree rotation must rotate the grid 90 degrees clockwise \
             (new row = old column ascending, new column = old row reversed); got {row_texts:?}"
    );
}

/// GH#1358 regression case: an ordinary upright table (spans at the
/// default `rotation_degrees = 0.0`) must produce the exact physical
/// grid it always did — this is the "0-degree path is bit-for-bit
/// unchanged" guarantee, exercised through the same fixture geometry as
/// the 90-degree test above so the only variable is rotation.
#[test]
fn detect_tables_from_intersections_leaves_upright_table_grid_unchanged() {
    let (lines, spans) = rotated_grid_fixture(0.0);
    let config = rotated_grid_config();

    let tables = detect_tables_from_intersections(&spans, &lines, &config);
    assert_eq!(tables.len(), 1, "expected exactly one detected table");
    let table = &tables[0];

    assert_eq!(table.col_count, 3, "an upright table's column count must not change");
    assert_eq!(table.rows.len(), 2, "an upright table's row count must not change");

    let row_texts: Vec<Vec<&str>> = table
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect())
        .collect();
    assert_eq!(
        row_texts,
        vec![vec!["R0C0", "R0C1", "R0C2"], vec!["R1C0", "R1C1", "R1C2"]],
        "an upright table must keep its physical top-to-bottom, \
             left-to-right row/column order; got {row_texts:?}"
    );
}

/// GH#1358: `dominant_table_rotation_quadrant` must require a *strict*
/// majority, not merely a plurality — a table whose spans split evenly
/// between two quadrants has no confident rotation and must fall back to
/// `0.0` (upright) rather than guess. This directly exercises the
/// "mixed case" requirement: disagreement is treated honestly (upright
/// fallback), not resolved by silently picking whichever quadrant sorts
/// first.
///
/// Against a naive plurality-vote implementation (`count >= total / 2`
/// or `max_by_key` alone, no strict-majority check), the tied case below
/// would return `90.0` (quadrant index 1 beats index 0 on the
/// `Reverse(index)` tie-break used for genuine ties within one count),
/// not `0.0`.
#[test]
fn dominant_table_rotation_quadrant_requires_strict_majority_not_plurality() {
    let cell = |texts_and_rotations: &[(&str, f32)]| TableCell {
        text: String::new(),
        spans: texts_and_rotations
            .iter()
            .map(|&(text, rotation)| TextSpan {
                rotation_degrees: rotation,
                ..create_test_span(text, 0.0, 0.0, 10.0, 10.0)
            })
            .collect(),
        colspan: 1,
        rowspan: 1,
        mcids: Vec::new(),
        bbox: None,
        is_header: false,
    };

    // Exactly 2 spans at 0 degrees and 2 at 90 degrees: a tie, no strict
    // majority. Must fall back to upright. ~keep
    let tied = Table {
        rows: vec![TableRow {
            cells: vec![cell(&[("a", 0.0), ("b", 0.0)]), cell(&[("c", 90.0), ("d", 90.0)])],
            is_header: false,
        }],
        has_header: false,
        col_count: 2,
        bbox: None,
        closed_box: false,
    };
    assert_eq!(
        dominant_table_rotation_quadrant(&tied),
        0.0,
        "a 2-vs-2 tie between quadrants must not be resolved into a rotation"
    );

    // 3 spans at 90 degrees vs 1 at 0 degrees: a strict majority (75%). ~keep
    let majority = Table {
        rows: vec![TableRow {
            cells: vec![cell(&[("a", 90.0), ("b", 90.0)]), cell(&[("c", 90.0), ("d", 0.0)])],
            is_header: false,
        }],
        has_header: false,
        col_count: 2,
        bbox: None,
        closed_box: false,
    };
    assert_eq!(
        dominant_table_rotation_quadrant(&majority),
        90.0,
        "a 3-vs-1 strict majority must select the majority quadrant"
    );
}

/// Borderless positive case: a text-clustered table whose spans are
/// uniformly rotated 90° must have its row/column axes transposed into
/// the table's own frame, exactly like the ruled-line case in
/// `detect_tables_from_intersections_transposes_90_degree_rotated_table_grid`.
///
/// Against unfixed code (`BUCKET_BORDERLESS_TABLE_GRID_IN_ROTATED_FRAME =
/// false`, or equivalently deleting the `reorient_table_to_rotated_frame`
/// call in `detect_tables_from_spans`), this table comes out as the
/// physical 2-row x 3-col grid -- `col_count == 3` (fails the first
/// assertion, which expects `2`) and row 0 is
/// `["R0C0", "R0C1", "R0C2"]` (fails the second assertion, which expects
/// `["R1C0", "R0C0"]`).
#[test]
fn detect_tables_from_spans_transposes_90_degree_rotated_borderless_grid() {
    let spans = borderless_rotated_grid_fixture(90.0);
    let config = TableDetectionConfig::default();

    let tables = detect_tables_from_spans(&spans, &config);
    assert_eq!(tables.len(), 1, "expected exactly one detected table");
    let table = &tables[0];

    assert_eq!(
        table.col_count, 2,
        "a 90-degree borderless table's 3 physical columns must become 2 table \
             columns (the physical row count), got {}",
        table.col_count
    );
    assert_eq!(
        table.rows.len(),
        3,
        "expected 3 rows after transposing 2 physical rows into 3"
    );

    let row_texts: Vec<Vec<&str>> = table
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect())
        .collect();
    assert_eq!(
        row_texts,
        vec![vec!["R1C0", "R0C0"], vec!["R1C1", "R0C1"], vec!["R1C2", "R0C2"],],
        "90-degree rotation must rotate the borderless grid 90 degrees clockwise \
             (new row = old column ascending, new column = old row reversed); got {row_texts:?}"
    );
}

/// Borderless positive case for the opposite quadrant: 270° transposes
/// the grid the other way round from 90° (new row = old column
/// *reversed*, new column = old row ascending), pinning down the
/// rotation direction rather than just "some transpose happened".
///
/// Against unfixed code, this comes out identically to the 90-degree
/// case above: `col_count == 3` (fails the first assertion, expects
/// `2`) with row 0 `["R0C0", "R0C1", "R0C2"]` (fails the second
/// assertion, which expects `["R0C2", "R1C2"]`).
#[test]
fn detect_tables_from_spans_transposes_270_degree_rotated_borderless_grid() {
    let spans = borderless_rotated_grid_fixture(270.0);
    let config = TableDetectionConfig::default();

    let tables = detect_tables_from_spans(&spans, &config);
    assert_eq!(tables.len(), 1, "expected exactly one detected table");
    let table = &tables[0];

    assert_eq!(
        table.col_count, 2,
        "a 270-degree borderless table's 3 physical columns must become 2 table \
             columns, got {}",
        table.col_count
    );
    assert_eq!(
        table.rows.len(),
        3,
        "expected 3 rows after transposing 2 physical rows into 3"
    );

    let row_texts: Vec<Vec<&str>> = table
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect())
        .collect();
    assert_eq!(
        row_texts,
        vec![vec!["R0C2", "R1C2"], vec!["R0C1", "R1C1"], vec!["R0C0", "R1C0"],],
        "270-degree rotation must rotate the borderless grid the opposite way \
             round from 90 degrees (new row = old column reversed, new column = old \
             row ascending); got {row_texts:?}"
    );
}

#[test]
fn intersection_merge_keeps_separated_schema_restarts_in_source_order() {
    let mut tables = vec![
        restart_grid(100.0, ["$1,076", "$1,706"]),
        restart_grid(164.0, ["$1,130", "$1,767"]),
        restart_grid(260.0, ["10", "20"]),
        restart_grid(315.0, ["30", "40"]),
    ];
    let horizontal = [150.0, 164.0, 260.0, 310.0, 315.0, 365.0].map(restart_rule);
    let vertical = [0.0, 300.0].map(|coord| Edge {
        coord,
        start: 260.0,
        end: 365.0,
    });
    let (cuts, _) = merge_vertically_adjacent_tables(&mut tables, &horizontal, &vertical);
    assert_eq!(tables.len(), 3);
    assert_eq!(tables[0].rows[2].cells[1].text, "$1,130");
    assert_eq!(tables[1].rows[2].cells[1].text, "$1,076");
    assert_eq!(tables[0].rows[3].cells[1].text, "$1,767");
    assert_eq!(tables[1].rows[3].cells[1].text, "$1,706");
    assert_eq!(tables[2].rows.len(), 8);
    assert_eq!(cuts, [None, None, Some(vec![4])]);
}

#[test]
fn unequal_ruled_schemas_require_independent_outlines_to_stay_separate() {
    let mut lower = restart_grid(100.0, ["$1,076", "$1,706"]);
    lower.col_count = 3;
    for row in &mut lower.rows {
        row.cells.truncate(3);
    }
    let upper = restart_grid(157.0, ["$1,130", "$1,767"]);
    let horizontal = [100.0, 150.0, 157.0, 207.0].map(restart_rule);
    let sides = |start, end| [0.0, 300.0].map(|coord| Edge { coord, start, end });
    let vertical = [sides(100.0, 150.0), sides(157.0, 207.0)].concat();

    let mut separate = vec![lower.clone(), upper.clone()];
    merge_vertically_adjacent_tables(&mut separate, &horizontal, &vertical);
    assert_eq!(separate.len(), 2, "independent closed grids must not merge");
    assert_eq!(separate[0].col_count, 5);
    assert_eq!(separate[1].col_count, 3);

    let bridge = Edge {
        coord: 150.0,
        start: 100.0,
        end: 207.0,
    };
    let mut bridged = vertical.clone();
    bridged.push(bridge);
    for (rules, sides) in [
        (horizontal.as_slice(), bridged.as_slice()),
        (&horizontal[1..], vertical.as_slice()),
        (horizontal.as_slice(), &vertical[1..]),
        (&horizontal[..2], vertical.as_slice()),
    ] {
        let mut continuing = vec![lower.clone(), upper.clone()];
        merge_vertically_adjacent_tables(&mut continuing, rules, sides);
        assert_eq!(continuing.len(), 1);
        assert_eq!(continuing[0].rows.len(), 8);
        assert!(continuing[0].rows.iter().all(|row| row.cells.len() == 5));
    }

    let merges = |parts: [Edge; 2], reverse: bool| {
        let mut ruling = vertical.clone();
        ruling.extend(parts);
        if reverse {
            ruling.reverse();
        }
        snap_edges(&mut ruling);
        let mut tables = vec![lower.clone(), upper.clone()];
        merge_vertically_adjacent_tables(&mut tables, &horizontal, &ruling);
        tables.len()
    };
    let first = Edge {
        coord: 150.0,
        start: 100.0,
        end: 153.5,
    };
    let touching = Edge {
        coord: 151.0,
        start: 153.5,
        end: 207.0,
    };
    let overlapping = Edge {
        start: 153.0,
        ..touching
    };
    let float_miss = Edge {
        start: 153.51,
        ..touching
    };
    assert_eq!(
        [
            merges([first, touching], false),
            merges([first, touching], true),
            merges([first, overlapping], false),
            merges([first, overlapping], true),
            merges([first, float_miss], false),
            merges([first, float_miss], true),
        ],
        [1; 6],
        "collinear segments that touch, overlap or miss by a float error connect the grids in either paint order",
    );
    let blank_gap = Edge {
        start: 154.0,
        ..touching
    };
    let different_axis = Edge {
        coord: 165.0,
        ..touching
    };
    for reverse in [false, true] {
        assert_eq!(merges([first, blank_gap], reverse), 2, "a real blank gap remains open");
        assert_eq!(
            merges([first, different_axis], reverse),
            2,
            "different axes do not join"
        );
    }
}

#[test]
fn outlined_tables_of_different_widths_stay_separate_in_page_order() {
    let wide = outlined_grid(
        0.0,
        147.0,
        300.0,
        &[
            &["Service", "Zone", "Period", "Capacity"],
            &["Iris", "North", "Winter", "350"],
            &["Hazel", "East", "Autumn", "470"],
        ],
    );
    let wide_pairs = outlined_grid(0.0, 147.0, 300.0, &[&["Region", "North"], &["Tier", "Gold"]]);
    let narrow = outlined_grid(0.0, 100.0, 150.0, &[&["Review", "Cadence"], &["Clock", "Week one"]]);
    for upper in [&wide, &wide_pairs] {
        assert_eq!(
            merge_and_split_outlined(&[&narrow, upper], &[]),
            [grid_texts(upper), grid_texts(&narrow)],
            "a narrow outlined table under a wider one keeps its own schema, below it",
        );
        let connector = Edge {
            coord: 0.0,
            start: 100.0,
            end: upper.0.bbox.unwrap().bottom(),
        };
        assert_eq!(merge_and_split_outlined(&[&narrow, upper], &[connector]).len(), 1);
    }
}

fn bridge_test_grid(x: f32, y: f32, width: f32, rows: &[&[&str]]) -> Table {
    let (mut table, _, _) = outlined_grid(x, y, width, rows);
    let cell_width = width / table.col_count as f32;
    let top = y + 20.0 * table.rows.len() as f32;
    for (row_index, row) in table.rows.iter_mut().enumerate() {
        for (col_index, cell) in row.cells.iter_mut().enumerate() {
            cell.bbox = Some(Rect::new(
                x + col_index as f32 * cell_width,
                top - (row_index + 1) as f32 * 20.0,
                cell_width,
                20.0,
            ));
        }
    }
    table
}

fn bridge_test_rows(table: &Table) -> Vec<Vec<&str>> {
    table
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.text.as_str()).collect())
        .collect()
}

#[test]
fn an_outer_bridge_without_grid_side_support_keeps_different_schemas_separate() {
    let lower_rows: &[&[&str]] = &[&["Details", "Count"], &["Parts", "5"]];
    let upper_rows: &[&[&str]] = &[
        &["Name", "Mass", "Unit"],
        &["Oak", "4", "kg"],
        &["Ash", "5", "kg"],
        &["Elm", "6", "kg"],
        &["Pine", "7", "kg"],
        &["Yew", "8", "kg"],
        &["Fir", "9", "kg"],
    ];
    let sibling_rows: &[&[&str]] = &[
        &["Section", "Value"],
        &["A", "1"],
        &["B", "2"],
        &["C", "3"],
        &["D", "4"],
    ];
    let lower = bridge_test_grid(0.0, 100.0, 150.0, lower_rows);
    let upper = bridge_test_grid(0.0, 147.0, 300.0, upper_rows);
    let sibling = bridge_test_grid(0.0, 340.0, 150.0, sibling_rows);
    let rail = Edge {
        coord: 0.0,
        start: 140.0,
        end: 147.0,
    };
    let supporting_rail = Edge {
        start: 120.0,
        end: 167.0,
        ..rail
    };
    let mut joined = vec![sibling.clone(), upper.clone(), lower.clone()];
    merge_vertically_adjacent_tables(&mut joined, &[], &[supporting_rail]);
    assert_eq!(joined.len(), 2);
    assert_eq!(
        bridge_test_rows(&joined[0]),
        [vec!["Details", "Count", ""], vec!["Parts", "5", ""],]
            .into_iter()
            .chain(upper_rows.iter().map(|row| row.to_vec()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        bridge_test_rows(&joined[1]),
        sibling_rows.iter().map(|row| row.to_vec()).collect::<Vec<_>>()
    );

    let mut tables = vec![sibling, upper, lower];
    merge_vertically_adjacent_tables(&mut tables, &[], &[rail]);
    assert_eq!(
        tables.iter().map(bridge_test_rows).collect::<Vec<_>>(),
        [lower_rows, upper_rows, sibling_rows].map(|rows| rows.iter().map(|row| row.to_vec()).collect::<Vec<_>>()),
    );
}

#[test]
fn incomplete_cell_geometry_and_equal_schemas_keep_the_existing_bridge_join() {
    let lower_rows: &[&[&str]] = &[&["Label", "Value"], &["Parts", "5"]];
    let wider_rows: &[&[&str]] = &[&["Name", "Mass", "Unit"], &["Oak", "4", "kg"]];
    let lower = bridge_test_grid(0.0, 100.0, 150.0, lower_rows);
    let upper = bridge_test_grid(0.0, 147.0, 300.0, wider_rows);
    let mut incomplete = lower.clone();
    incomplete.rows[0].cells[0].bbox = None;
    let same_schema = bridge_test_grid(0.0, 147.0, 300.0, lower_rows);
    let rail = Edge {
        coord: 0.0,
        start: 140.0,
        end: 147.0,
    };
    for mut tables in [vec![incomplete, upper], vec![lower, same_schema]] {
        merge_vertically_adjacent_tables(&mut tables, &[], &[rail]);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].rows.len(), 4);
    }
}

#[test]
fn an_aggregate_checks_the_last_original_grid_at_the_next_bridge() {
    let a = bridge_test_grid(0.0, 100.0, 300.0, &[&["Species", "Mass", "Unit"], &["Oak", "4", "kg"]]);
    let b = bridge_test_grid(0.0, 147.0, 150.0, &[&["Notes", "Count"], &["Samples", "6"]]);
    let c = bridge_test_grid(0.0, 194.0, 300.0, &[&["Species", "Mass", "Unit"], &["Fir", "9", "kg"]]);
    let rails = [
        Edge {
            coord: 0.0,
            start: 120.0,
            end: 167.0,
        },
        Edge {
            coord: 0.0,
            start: 187.0,
            end: 194.0,
        },
    ];
    let mut tables = vec![c, a, b];
    merge_vertically_adjacent_tables(&mut tables, &[], &rails);
    assert_eq!(
        tables.iter().map(bridge_test_rows).collect::<Vec<_>>(),
        [
            vec![
                vec!["Species", "Mass", "Unit"],
                vec!["Oak", "4", "kg"],
                vec!["Notes", "Count", ""],
                vec!["Samples", "6", ""],
            ],
            vec![vec!["Species", "Mass", "Unit"], vec!["Fir", "9", "kg"]],
        ],
    );
}

#[test]
fn outlined_same_schema_stack_merges_in_top_down_order() {
    let upper = outlined_grid(0.0, 147.0, 300.0, &[&["Region", "North"], &["Tier", "Gold"]]);
    let lower = outlined_grid(0.0, 100.0, 300.0, &[&["Owner", "Operations"], &["Window", "Night"]]);
    assert_eq!(
        merge_and_split_outlined(&[&lower, &upper], &[]),
        [[grid_texts(&upper), grid_texts(&lower)].concat()],
    );
}

#[test]
fn outlined_header_band_above_a_double_rule_stays_a_separate_table_above_the_body() {
    let band = outlined_grid(0.0, 143.0, 300.0, &[&["", "Revenue", "Margin"]]);
    let body = outlined_grid(
        0.0,
        80.0,
        300.0,
        &[
            &["Region", "2024", "2025", "2024", "2025"],
            &["North", "120", "135", "8%", "9%"],
            &["South", "98", "104", "6%", "7%"],
        ],
    );
    assert_eq!(
        merge_and_split_outlined(&[&body, &band], &[]),
        [grid_texts(&band), grid_texts(&body)],
    );
}

#[test]
fn outlined_totals_box_under_an_item_grid_stays_a_separate_table() {
    let items = outlined_grid(
        0.0,
        126.0,
        300.0,
        &[
            &["Item", "Qty", "Price", "Amount"],
            &["Bolt", "10", "20", "200"],
            &["Nut", "50", "20", "1,000"],
        ],
    );
    let totals = outlined_grid(0.0, 80.0, 300.0, &[&["Subtotal", "1,200"], &["Total", "1,320"]]);
    assert_eq!(
        merge_and_split_outlined(&[&totals, &items], &[]),
        [grid_texts(&items), grid_texts(&totals)],
    );
}

#[test]
fn intersection_merge_still_joins_repeated_header_with_continuous_ruling() {
    let horizontal = [150.0, 164.0].map(restart_rule);
    let bridge = Edge {
        coord: 0.0,
        start: 100.0,
        end: 214.0,
    };
    let lower = restart_grid(100.0, ["$1,076", "$1,706"]);
    let upper = restart_grid(164.0, ["$1,130", "$1,767"]);
    for (horizontal, vertical) in [
        (horizontal.as_slice(), std::slice::from_ref(&bridge)),
        (&horizontal[..1], &[][..]),
    ] {
        let mut tables = vec![lower.clone(), upper.clone()];
        merge_vertically_adjacent_tables(&mut tables, horizontal, vertical);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].rows.len(), 8);
    }
}

#[test]
fn intersection_merge_orders_mixed_restart_continuations_after_dividers() {
    let lower = restart_grid(100.0, ["$1,076", "$1,706"]);
    let upper = restart_grid(164.0, ["$1,130", "$1,767"]);
    let mut continuation = restart_grid(219.0, ["$2,130", "$2,767"]);
    continuation.rows.drain(..2);
    let vertical = [0.0, 300.0].map(|coord| Edge {
        coord,
        start: 164.0,
        end: 269.0,
    });
    for ruled in [false, true] {
        let mut horizontal = vec![restart_rule(150.0), restart_rule(164.0)];
        if ruled {
            horizontal.extend([214.0, 219.0, 269.0].map(restart_rule));
        }
        let vertical = if ruled { vertical.as_slice() } else { &[] };
        let mut tables = vec![lower.clone(), upper.clone(), continuation.clone()];
        let (cuts, restart_members) = merge_vertically_adjacent_tables(&mut tables, &horizontal, vertical);
        assert_eq!(cuts[0], Some(vec![4]));
        let tables = split_tables_at_section_dividers(
            tables,
            cuts,
            &restart_members,
            &[],
            vertical,
            &TableDetectionConfig::default(),
        );
        assert_eq!(tables.len(), 2);
        let values: Vec<_> = tables[0].rows.iter().map(|row| row.cells[1].text.as_str()).collect();
        assert_eq!(values, ["$2,130", "$2,767", "", "1Q 2019", "$1,130", "$1,767"]);
        assert_eq!(tables[1].rows[2].cells[1].text, "$1,076");
    }
}

#[test]
fn intersection_merge_descending_cut_uses_last_leading_edge_but_excludes_outer_edges() {
    let rows = [Some((40.0, 50.0)), Some((25.0, 35.0)), Some((10.0, 20.0))];
    assert_eq!(nearest_descending_section_cut(&rows, 20.0, 2.0), Some(1));
    assert_eq!(nearest_descending_section_cut(&rows, 10.0, 2.0), None);
    assert_eq!(nearest_descending_section_cut(&rows, 50.0, 2.0), None);
}

#[test]
fn intersection_merge_orders_positioned_parts_after_real_divider_split() {
    let position = |mut table: Table| {
        let bbox = table.bbox.unwrap();
        let height = bbox.height / table.rows.len() as f32;
        for (row_index, row) in table.rows.iter_mut().enumerate() {
            let y = bbox.bottom() - (row_index + 1) as f32 * height;
            for (column, cell) in row.cells.iter_mut().enumerate() {
                cell.bbox = Some(Rect::new(column as f32 * 60.0, y, 60.0, height));
            }
        }
        table
    };
    let lower = position(restart_grid(100.0, ["$1,076", "$1,706"]));
    let mut upper = position(restart_grid(164.0, ["$1,130", "$1,767"]));
    for cell in &mut upper.rows[0].cells {
        cell.bbox.as_mut().unwrap().height -= 1.0;
    }
    for cell in &mut upper.rows[2].cells {
        let bounds = cell.bbox.as_mut().unwrap();
        bounds.y += 1.0;
        bounds.height -= 1.0;
    }
    let mut continuation = restart_grid(214.0, ["$2,130", "$2,767"]);
    continuation.rows.drain(..2);
    let mut continuation = position(continuation);
    // Ink bounds sit just above each row's lower rule. The divider
    // matches the next row's high edge without tying the preceding edge. ~keep
    for row in &mut continuation.rows {
        for cell in &mut row.cells {
            let bbox = cell.bbox.unwrap();
            cell.bbox = Some(Rect::new(bbox.x, bbox.y + 1.0, bbox.width, bbox.height - 1.0));
        }
    }
    for ruled in [false, true] {
        let mut horizontal = vec![
            restart_rule(150.0),
            restart_rule(164.0),
            restart_rule(189.0),
            restart_rule(214.0),
        ];
        let sides = |start, end| [0.0, 300.0].map(|coord| Edge { coord, start, end });
        let mut vertical = sides(164.0, 214.0).to_vec();
        if ruled {
            horizontal.push(restart_rule(264.0));
            vertical.extend(sides(214.0, 264.0));
        }
        let mut tables = vec![lower.clone(), upper.clone(), continuation.clone()];
        let (cuts, restart_members) = merge_vertically_adjacent_tables(&mut tables, &horizontal, &vertical);
        assert_eq!(tables.iter().map(|table| table.rows.len()).collect::<Vec<_>>(), [6, 4]);
        assert_eq!(restart_members, [true, true]);
        for (divider, counts) in [(215.0, [2, 4, 4]), (240.0, [1, 5, 4]), (176.5, [5, 1, 4])] {
            let parts = split_tables_at_section_dividers(
                tables.clone(),
                cuts.clone(),
                &restart_members,
                &[restart_rule(divider)],
                &[],
                &TableDetectionConfig::default(),
            );
            assert_eq!(parts.iter().map(|table| table.rows.len()).collect::<Vec<_>>(), counts);
            let values: Vec<_> = parts[..2]
                .iter()
                .flat_map(|part| &part.rows)
                .map(|row| row.cells[1].text.as_str())
                .collect();
            assert_eq!(values, ["$2,130", "$2,767", "", "1Q 2019", "$1,130", "$1,767"]);
            assert_eq!(parts[2].rows[2].cells[1].text, "$1,076");
        }
    }
}

#[test]
fn test_merge_vertically_adjacent_tables() {
    // Two tables with 3 columns each, bboxes separated by 5pt (< ADJACENT_TABLE_MERGE_GAP).
    // ~keep
    let table1 = Table {
        rows: vec![TableRow {
            cells: vec![
                TableCell {
                    text: "A".into(),
                    spans: Vec::new(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: vec![],
                    bbox: None,
                    is_header: false,
                },
                TableCell {
                    text: "B".into(),
                    spans: Vec::new(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: vec![],
                    bbox: None,
                    is_header: false,
                },
                TableCell {
                    text: "C".into(),
                    spans: Vec::new(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: vec![],
                    bbox: None,
                    is_header: false,
                },
            ],
            is_header: false,
        }],
        has_header: false,
        col_count: 3,
        bbox: Some(Rect::new(0.0, 100.0, 300.0, 50.0)),
        closed_box: false,
    };
    let table2 = Table {
        rows: vec![TableRow {
            cells: vec![
                TableCell {
                    text: "D".into(),
                    spans: Vec::new(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: vec![],
                    bbox: None,
                    is_header: false,
                },
                TableCell {
                    text: "E".into(),
                    spans: Vec::new(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: vec![],
                    bbox: None,
                    is_header: false,
                },
                TableCell {
                    text: "F".into(),
                    spans: Vec::new(),
                    colspan: 1,
                    rowspan: 1,
                    mcids: vec![],
                    bbox: None,
                    is_header: false,
                },
            ],
            is_header: false,
        }],
        has_header: false,
        col_count: 3,
        bbox: Some(Rect::new(0.0, 155.0, 300.0, 50.0)),
        closed_box: false,
    };

    let mut tables = vec![table1, table2];
    let (cuts, _) = merge_vertically_adjacent_tables(&mut tables, &[], &[]);
    assert_eq!(
        cuts,
        vec![None],
        "Merge without a ruled outline does not change fragment order"
    );
    assert_eq!(tables.len(), 1, "Adjacent tables should be merged into one");
    assert_eq!(tables[0].rows.len(), 2, "Merged table should have 2 rows");
    assert_eq!(tables[0].col_count, 3);
}

#[test]
fn test_no_merge_when_gap_too_large() {
    let table1 = Table {
        rows: vec![TableRow {
            cells: vec![TableCell {
                text: "A".into(),
                spans: Vec::new(),
                colspan: 1,
                rowspan: 1,
                mcids: vec![],
                bbox: None,
                is_header: false,
            }],
            is_header: false,
        }],
        has_header: false,
        col_count: 1,
        bbox: Some(Rect::new(0.0, 100.0, 300.0, 50.0)),
        closed_box: false,
    };
    let table2 = Table {
        rows: vec![TableRow {
            cells: vec![TableCell {
                text: "B".into(),
                spans: Vec::new(),
                colspan: 1,
                rowspan: 1,
                mcids: vec![],
                bbox: None,
                is_header: false,
            }],
            is_header: false,
        }],
        has_header: false,
        col_count: 1,
        // Top at 200, gap = 200 - 150 = 50pt >> ADJACENT_TABLE_MERGE_GAP ~keep
        bbox: Some(Rect::new(0.0, 200.0, 300.0, 50.0)),
        closed_box: false,
    };

    let mut tables = vec![table1, table2];
    let _ = merge_vertically_adjacent_tables(&mut tables, &[], &[]);
    assert_eq!(tables.len(), 2, "Tables with large gap should NOT be merged");
}

#[test]
fn test_census_h_and_v_in_different_regions() {
    // Census-style layout: H-lines at y=100, y=50 spanning full width (x=36..576)
    // V-lines at y=500..550 at positions x=36, 117, 197, 277, 357, 437, 517, 576
    // The H and V lines DON'T physically cross (different Y regions)
    // But they should produce a table via extended grid. ~keep
    let lines = vec![
        make_h_line(36.0, 100.0, 540.0),
        make_h_line(36.0, 50.0, 540.0),
        make_v_line(36.0, 500.0, 50.0),
        make_v_line(117.0, 500.0, 50.0),
        make_v_line(197.0, 500.0, 50.0),
        make_v_line(277.0, 500.0, 50.0),
        make_v_line(357.0, 500.0, 50.0),
        make_v_line(437.0, 500.0, 50.0),
        make_v_line(517.0, 500.0, 50.0),
        make_v_line(576.0, 500.0, 50.0),
    ];

    let spans = vec![
        create_test_span("A", 60.0, 70.0, 20.0, 10.0),
        create_test_span("B", 140.0, 70.0, 20.0, 10.0),
        create_test_span("C", 220.0, 70.0, 20.0, 10.0),
        create_test_span("D", 300.0, 70.0, 20.0, 10.0),
        create_test_span("E", 380.0, 70.0, 20.0, 10.0),
        create_test_span("F", 460.0, 70.0, 20.0, 10.0),
        create_test_span("G", 540.0, 70.0, 20.0, 10.0),
    ];

    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_with_lines(&spans, &lines, &config);
    assert!(
        !tables.is_empty(),
        "Census layout with H/V in different Y regions should produce at least 1 table"
    );
    let table = &tables[0];
    // Should have ~7 columns (8 V-lines = 7 column spans) and 1 row (2 H-lines = 1 row) ~keep
    assert!(
        table.col_count >= 5,
        "Census table should have at least 5 columns, got {}",
        table.col_count
    );
}

#[test]
fn test_w2_grid_not_fragmented() {
    // W-2 style: V-lines at x=100,200,300 spanning y=100..700 (full form)
    // V-lines at x=350,450 spanning y=300..500 (sub-section only)
    // H-lines at y=100,200,300,400,500,600,700
    // Should produce 1 table (or a few that merge), not 5+ fragments. ~keep
    let lines = vec![
        make_v_line(100.0, 100.0, 600.0),
        make_v_line(200.0, 100.0, 600.0),
        make_v_line(300.0, 100.0, 600.0),
        make_v_line(350.0, 300.0, 200.0),
        make_v_line(450.0, 300.0, 200.0),
        make_h_line(100.0, 100.0, 350.0),
        make_h_line(100.0, 200.0, 350.0),
        make_h_line(100.0, 300.0, 350.0),
        make_h_line(100.0, 400.0, 350.0),
        make_h_line(100.0, 500.0, 350.0),
        make_h_line(100.0, 600.0, 350.0),
        make_h_line(100.0, 700.0, 350.0),
    ];

    let spans = vec![
        create_test_span("R1C1", 120.0, 150.0, 30.0, 10.0),
        create_test_span("R1C2", 220.0, 150.0, 30.0, 10.0),
        create_test_span("R2C1", 120.0, 250.0, 30.0, 10.0),
        create_test_span("R2C2", 220.0, 250.0, 30.0, 10.0),
        create_test_span("R3C1", 120.0, 350.0, 30.0, 10.0),
        create_test_span("R3C2", 220.0, 350.0, 30.0, 10.0),
        create_test_span("R4C1", 120.0, 450.0, 30.0, 10.0),
        create_test_span("R4C2", 220.0, 450.0, 30.0, 10.0),
        create_test_span("R5C1", 120.0, 550.0, 30.0, 10.0),
        create_test_span("R5C2", 220.0, 550.0, 30.0, 10.0),
        create_test_span("R6C1", 120.0, 650.0, 30.0, 10.0),
        create_test_span("R6C2", 220.0, 650.0, 30.0, 10.0),
    ];

    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 4,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_with_lines(&spans, &lines, &config);
    assert!(
        tables.len() <= 2,
        "W-2 grid should produce at most 2 tables (not fragmented into {})",
        tables.len()
    );
    let total_filled: usize = tables
        .iter()
        .flat_map(|t| &t.rows)
        .flat_map(|r| &r.cells)
        .filter(|c| !c.text.is_empty())
        .count();
    assert!(
        total_filled >= 8,
        "W-2 tables should capture most text spans, got {}",
        total_filled
    );
}

#[test]
fn test_invoice_still_separate_tables() {
    let lines = vec![
        make_h_line(410.0, 83.0, 125.0),
        make_h_line(410.0, 142.0, 125.0),
        make_v_line(410.0, 71.0, 72.0),
        make_v_line(535.0, 71.0, 72.0),
        make_h_line(22.0, 150.0, 567.0),
        make_h_line(22.0, 553.0, 567.0),
        make_v_line(22.0, 150.0, 403.0),
        make_v_line(103.0, 150.0, 403.0),
        make_v_line(490.0, 150.0, 403.0),
        make_v_line(541.0, 150.0, 403.0),
        make_v_line(589.0, 150.0, 403.0),
    ];

    let mut spans = vec![
        create_test_span("Balance Due", 420.0, 100.0, 80.0, 10.0),
        create_test_span("$500.00", 420.0, 120.0, 60.0, 10.0),
    ];
    for i in 0..6 {
        let y = 160.0 + i as f32 * 60.0;
        spans.push(create_test_span("Date", 30.0, y, 40.0, 10.0));
        spans.push(create_test_span("Code", 110.0, y, 40.0, 10.0));
        spans.push(create_test_span("Desc", 200.0, y, 200.0, 10.0));
        spans.push(create_test_span("$100", 500.0, y, 30.0, 10.0));
    }

    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 1,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_with_lines(&spans, &lines, &config);
    assert!(
        tables.len() >= 2,
        "Invoice should produce at least 2 separate tables (header + main), got {}",
        tables.len()
    );
}

#[test]
fn test_two_column_table_detection() {
    let mut spans = vec![
        create_test_span("Abstract", 50.0, 700.0, 60.0, 12.0),
        create_test_span("We present a novel approach to language", 50.0, 680.0, 230.0, 12.0),
        create_test_span("Results show improvements across all", 50.0, 660.0, 230.0, 12.0),
        create_test_span("benchmarks with significant gains on", 50.0, 640.0, 230.0, 12.0),
        create_test_span("standard evaluation metrics.", 50.0, 620.0, 180.0, 12.0),
    ];

    spans.push(create_test_span("Model", 320.0, 700.0, 40.0, 12.0));
    spans.push(create_test_span("F1", 420.0, 700.0, 15.0, 12.0));
    spans.push(create_test_span("Acc", 500.0, 700.0, 20.0, 12.0));
    spans.push(create_test_span("BERT", 320.0, 680.0, 30.0, 12.0));
    spans.push(create_test_span("92.4", 420.0, 680.0, 25.0, 12.0));
    spans.push(create_test_span("89.1", 500.0, 680.0, 25.0, 12.0));
    spans.push(create_test_span("GPT", 320.0, 660.0, 25.0, 12.0));
    spans.push(create_test_span("91.2", 420.0, 660.0, 25.0, 12.0));
    spans.push(create_test_span("88.3", 500.0, 660.0, 25.0, 12.0));

    let config = TableDetectionConfig::default();
    let tables = detect_tables_from_spans_column_aware(&spans, &config);

    assert_eq!(
        tables.len(),
        1,
        "Should detect exactly 1 table in the right column, got {}",
        tables.len()
    );
    assert_eq!(
        tables[0].col_count, 3,
        "Table should have 3 columns, got {}",
        tables[0].col_count
    );
}

#[test]
fn test_single_column_no_regression() {
    let spans = vec![
        create_test_span("Introduction", 50.0, 700.0, 80.0, 14.0),
        create_test_span(
            "This paper presents a comprehensive study of natural language",
            50.0,
            680.0,
            450.0,
            12.0,
        ),
        create_test_span(
            "processing techniques applied to large-scale document analysis.",
            50.0,
            660.0,
            430.0,
            12.0,
        ),
        create_test_span(
            "Our approach builds on recent advances in transformer architectures",
            50.0,
            640.0,
            460.0,
            12.0,
        ),
        create_test_span(
            "and demonstrates improvements across multiple benchmarks.",
            50.0,
            620.0,
            400.0,
            12.0,
        ),
        create_test_span(
            "We evaluate our method on standard datasets and report results.",
            50.0,
            600.0,
            420.0,
            12.0,
        ),
    ];

    let config = TableDetectionConfig::default();
    let tables = detect_tables_from_spans_column_aware(&spans, &config);
    assert!(
        tables.is_empty(),
        "Single-column paragraph text should not be detected as a table, got {} table(s)",
        tables.len()
    );
}

#[test]
fn test_h_rule_bounded_text_table() {
    let lines = vec![make_h_line(50.0, 750.0, 350.0), make_h_line(50.0, 700.0, 350.0)];

    let spans = vec![
        create_test_span("Model", 60.0, 740.0, 50.0, 10.0),
        create_test_span("Acc", 180.0, 740.0, 30.0, 10.0),
        create_test_span("F1", 280.0, 740.0, 20.0, 10.0),
        create_test_span("BERT", 60.0, 728.0, 40.0, 10.0),
        create_test_span("84.6", 180.0, 728.0, 30.0, 10.0),
        create_test_span("83.4", 280.0, 728.0, 30.0, 10.0),
        create_test_span("GPT", 60.0, 716.0, 35.0, 10.0),
        create_test_span("82.1", 180.0, 716.0, 30.0, 10.0),
        create_test_span("81.0", 280.0, 716.0, 30.0, 10.0),
        create_test_span("XLNet", 60.0, 704.0, 45.0, 10.0),
        create_test_span("85.2", 180.0, 704.0, 30.0, 10.0),
        create_test_span("84.1", 280.0, 704.0, 30.0, 10.0),
    ];

    let config = TableDetectionConfig::default();
    let tables = detect_tables_with_lines(&spans, &lines, &config);
    assert!(
        !tables.is_empty(),
        "Should detect at least 1 table from text within H-line boundaries"
    );
    let table = &tables[0];
    assert!(
        table.col_count >= 3,
        "Expected at least 3 columns, got {}",
        table.col_count
    );
    assert!(
        table.rows.len() >= 3,
        "Expected at least 3 rows, got {}",
        table.rows.len()
    );
}

#[test]
fn strict_lines_keep_a_rules_only_table_beside_a_grid() {
    let grid = [
        ["Item", "Qty", "Price"],
        ["Bolt", "40", "0.10"],
        ["Nut", "40", "0.05"],
        ["Washer", "80", "0.02"],
    ];
    let ruled = [
        ["Region", "Sales", "Growth"],
        ["Northland", "120", "3.1"],
        ["Eastmark", "95", "2.4"],
        ["Southvale", "88", "1.9"],
    ];
    let mut lines: Vec<_> = (0..=4)
        .map(|i| make_h_line(50.0, 750.0 - i as f32 * 15.0, 300.0))
        .collect();
    lines.extend([50.0, 150.0, 250.0, 350.0].map(|x| make_v_line(x, 690.0, 60.0)));
    lines.extend([600.0, 585.0, 540.0].map(|y| make_h_line(50.0, y, 300.0)));
    let mut spans = ruled_rows(&grid, 750.0);
    spans.extend(ruled_rows(&ruled, 600.0));

    let tables = detect_tables_with_lines(&spans, &lines, &TableDetectionConfig::strict());

    let booktabs = tables
        .iter()
        .find(|t| t.rows.iter().any(|r| r.cells.iter().any(|c| c.text == "Southvale")))
        .expect("rules-only table beside the grid");
    assert_eq!(tables.len(), 2);
    assert_eq!(booktabs.rows.len(), 4, "header above the midrule stays in the table");
    assert_eq!(booktabs.rows[0].cells[0].text, "Region");
}

#[test]
fn h_rules_under_every_row_form_one_table() {
    let rows = [
        ["Code", "Name", "Rate"],
        ["A1", "Alpha", "1.5"],
        ["B2", "Beta", "2.5"],
        ["C3", "Gamma", "3.5"],
    ];
    let lines: Vec<_> = (0..=4)
        .map(|i| make_h_line(50.0, 600.0 - i as f32 * 15.0, 300.0))
        .collect();
    let spans = ruled_rows(&rows, 600.0);

    let tables = detect_tables_with_lines(&spans, &lines, &TableDetectionConfig::default());

    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].rows.len(), 4);
}

#[test]
fn joined_header_band_keeps_the_body_columns_past_its_rule() {
    let lines = vec![
        make_h_line(50.0, 600.0, 300.0),
        make_h_line(60.0, 585.0, 300.0),
        make_h_line(70.0, 540.0, 300.0),
    ];
    let mut spans: Vec<_> = ["Code", "Name", "Rate"]
        .iter()
        .zip([80.0, 180.0, 280.0])
        .map(|(t, x)| create_test_span(t, x, 589.0, 40.0, 10.0))
        .collect();
    for (i, row) in [
        ["A1", "Alpha", "1.5", "x"],
        ["B2", "Beta", "2.5", "y"],
        ["C3", "Gamma", "3.5", "z"],
    ]
    .iter()
    .enumerate()
    {
        let y = 574.0 - i as f32 * 12.0;
        spans.extend(
            row.iter()
                .zip([80.0, 180.0, 280.0, 345.0])
                .map(|(t, x)| create_test_span(t, x, y, 20.0, 10.0)),
        );
    }

    let tables = detect_tables_with_lines(&spans, &lines, &TableDetectionConfig::default());

    let cells: Vec<&str> = tables
        .iter()
        .flat_map(|t| &t.rows)
        .flat_map(|r| &r.cells)
        .map(|c| c.text.as_str())
        .collect();
    assert!(
        cells.contains(&"z"),
        "body column past the header rule stays in the table: {cells:?}"
    );
}

#[test]
fn exact_section_cut_rejects_a_nonadjacent_crossing_row() {
    let divider = [590.0];
    let legacy = [0];
    let rows = [
        Some((550.0, 680.0)),
        Some((590.0, 620.0)),
        Some((560.0, 590.0)),
        Some((530.0, 560.0)),
    ];
    assert_eq!(exact_section_cuts(&rows, &divider, &legacy), None);
}

#[test]
fn exact_section_cut_rejects_unknown_and_wrong_side_rows() {
    let divider = [590.0];
    let legacy = [0];
    for first in [None, Some((510.0, 530.0))] {
        let rows = [first, Some((590.0, 620.0)), Some((560.0, 590.0)), Some((530.0, 560.0))];
        assert_eq!(exact_section_cuts(&rows, &divider, &legacy), None);
    }
}

#[test]
fn exact_section_cut_accepts_contained_rows_in_both_orders() {
    let divider = [590.0];
    let legacy = [0];
    let mut rows = [
        Some((620.0, 650.0)),
        Some((590.0, 620.0)),
        Some((560.0, 590.0)),
        Some((530.0, 560.0)),
    ];
    assert_eq!(exact_section_cuts(&rows, &divider, &legacy), Some(vec![1]));
    rows.reverse();
    assert_eq!(exact_section_cuts(&rows, &divider, &legacy), Some(vec![1]));
}

#[test]
fn test_split_table_at_section_dividers() {
    // Simulate a multi-section form with 3 sections separated by
    // full-width H-lines.  Each section has its OWN vertical grid lines
    // (they don't span across section boundaries).
    //
    // Section 1: y=10..40   (3 rows, H-lines at y=10,20,30,40)
    // Section 2: y=40..70   (3 rows, H-lines at y=40,50,60,70)
    // Section 3: y=70..100  (3 rows, H-lines at y=70,80,90,100)
    //
    // V-lines per section: x=10,40,70,100 but only within each section's
    // Y-range, so no V-edge crosses y=40 or y=70. ~keep

    let mut lines: Vec<crate::elements::PathContent> = Vec::new();

    for i in 0..=9 {
        let y = 10.0 + i as f32 * 10.0;
        lines.push(make_h_line(10.0, y, 90.0));
    }

    for &x in &[10.0, 40.0, 70.0, 100.0] {
        lines.push(make_v_line(x, 10.0, 30.0));
    }
    for &x in &[10.0, 40.0, 70.0, 100.0] {
        lines.push(make_v_line(x, 40.0, 30.0));
    }
    for &x in &[10.0, 40.0, 70.0, 100.0] {
        lines.push(make_v_line(x, 70.0, 30.0));
    }

    let mut spans = Vec::new();
    for row in 0..9 {
        let y = 15.0 + row as f32 * 10.0;
        for col in 0..3 {
            let x = 15.0 + col as f32 * 30.0;
            let label = format!("S{}-R{}-C{}", row / 3 + 1, row % 3 + 1, col + 1);
            spans.push(create_test_span(&label, x, y, 20.0, 8.0));
        }
    }

    let config = TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        ..TableDetectionConfig::default()
    };

    let tables = detect_tables_with_lines(&spans, &lines, &config);

    // The full-width H-lines at y=40 and y=70 have no V-edges crossing
    // through them, so they should be detected as section dividers.
    // We expect 3 tables (one per section). ~keep
    assert!(
        tables.len() >= 3,
        "Expected at least 3 tables after section-divider splitting, got {}",
        tables.len()
    );
    for (i, t) in tables.iter().enumerate() {
        assert_eq!(t.col_count, 3, "Table {} should have 3 columns, got {}", i, t.col_count);
    }
}

#[test]
fn should_preserve_valid_sections_around_an_undersized_section() {
    let mut rows = Vec::new();
    for row_index in 0..7 {
        let mut row = TableRow::new(false);
        for column in 0..3 {
            let mut cell = TableCell::new(format!("R{row_index}C{column}"), false);
            cell.bbox = Some(Rect::new(
                10.0 + column as f32 * 30.0,
                10.0 + row_index as f32 * 10.0,
                30.0,
                10.0,
            ));
            row.cells.push(cell);
        }
        rows.push(row);
    }
    let table = Table {
        rows,
        col_count: 3,
        has_header: false,
        bbox: Some(Rect::new(10.0, 10.0, 90.0, 70.0)),
        closed_box: false,
    };
    let original = header_source_diagnostic::rows(&table.rows);
    let horizontal: Vec<_> = [20.0, 40.0, 50.0]
        .into_iter()
        .map(|coord| Edge {
            coord,
            start: 10.0,
            end: 100.0,
        })
        .collect();
    let vertical: Vec<_> = [(10.0, 40.0), (40.0, 50.0), (50.0, 80.0)]
        .into_iter()
        .flat_map(|(start, end)| {
            [10.0, 40.0, 70.0, 100.0]
                .into_iter()
                .map(move |coord| Edge { coord, start, end })
        })
        .collect();
    let parts = split_table_at_section_dividers(table, &horizontal, &vertical, &TableDetectionConfig::default(), false);
    let lengths: Vec<_> = parts.iter().map(|part| part.rows.len()).collect();
    assert_eq!(lengths, [3, 4], "the small section must not veto both valid sections");
    let retained: Vec<_> = parts.into_iter().flat_map(|part| part.rows).collect();
    assert_eq!(
        header_source_diagnostic::rows(&retained),
        original,
        "every cell and its metadata survives once"
    );
}

/// 6 columns, 6 rows, modal rows alternate between {0,1,2} and
/// {3,4,5}. Two disconnected components of 3 columns each, each
/// with 3 modal rows of support. Default profile.
#[test]
fn validate_rejects_split_column_groups() {
    let grid = make_split_grid(6, 6);
    let config = TableDetectionConfig::default();
    assert!(!validate_table_structure_internal(&grid, &config));
}

/// Same fixture, strict profile. The strict profile's stronger
/// regular_row_ratio (0.8) does not catch this; the split-column
/// detector does.
#[test]
fn validate_rejects_split_column_groups_under_strict_profile() {
    let grid = make_split_grid(6, 6);
    let config = TableDetectionConfig::strict();
    assert!(!validate_table_structure_internal(&grid, &config));
}

/// 11 columns, 5 rows, every row populates every column. One
/// component spanning all columns → accepted.
#[test]
fn validate_accepts_dense_table() {
    let grid = make_uniform_grid(11, 5, 11);
    let config = TableDetectionConfig::default();
    assert!(validate_table_structure_internal(&grid, &config));
}

/// 6 columns, 5 rows, every row populates the first 4 columns.
/// The old density gate would have admitted this at the boundary
/// (4/6 = 2/3). One connected component of 4 columns → accepted.
#[test]
fn validate_accepts_sparse_connected_table() {
    let grid = make_uniform_grid(6, 5, 4);
    let config = TableDetectionConfig::default();
    assert!(validate_table_structure_internal(&grid, &config));
}

/// 8 columns, 12 rows, grouped row-headers occupy the first 2
/// columns and are populated only in the first row of each group
/// of 4. Models arxiv_2510.24670v2's failure shape (post-
/// clustering): 9 modal data rows populate columns 2..8, six data
/// columns all connected, one component → accepted. The real
/// failure may also involve upstream column over-counting; this
/// fixture pins the validator-level property we care about:
/// sparse modal rows whose populated columns form one connected
/// component must be accepted.
#[test]
fn validate_accepts_hierarchical_grouped_table() {
    let grid = make_grouped_grid(8, 12, 2, 4);
    let config = TableDetectionConfig::default();
    assert!(validate_table_structure_internal(&grid, &config));
}

/// num_cols = 3 short-circuits has_split_modal_column_groups
/// (num_cols < 4), so a small dense grid passes. Documents the
/// boundary.
#[test]
fn validate_accepts_three_column_grid() {
    let grid = make_uniform_grid(3, 4, 3);
    let config = TableDetectionConfig::default();
    assert!(validate_table_structure_internal(&grid, &config));
}

/// Two vertically-adjacent fragments with identical column structure
/// merge into a single multi-row table.  Models the fragmented-table
/// pattern where every horizontal ruling line produces a
/// separate 1-row Table.
#[test]
fn consolidate_merges_adjacent_aligned_fragments() {
    let upper = make_fragment(90.0, 480.0, 420.0, 16.0, 8);
    let lower = make_fragment(90.0, 464.0, 420.0, 16.0, 8);
    // ~keep
    let merged = consolidate_adjacent_table_fragments(vec![upper, lower]);
    assert_eq!(merged.len(), 1, "two aligned adjacent fragments must merge");
    assert_eq!(merged[0].rows.len(), 2, "merged rows are concatenated");
    let bb = merged[0].bbox.expect("merged bbox preserved");
    assert!((bb.x - 90.0).abs() < 0.1);
    assert!((bb.width - 420.0).abs() < 0.1);
    assert!((bb.height - 32.0).abs() < 0.1);
}

/// Fragments separated by more than `Y_TOLERANCE = 3pt` must NOT merge —
/// they represent two distinct tables (e.g. two unrelated grids on the
/// same page).
#[test]
fn consolidate_does_not_merge_non_adjacent_fragments() {
    let upper = make_fragment(90.0, 600.0, 420.0, 16.0, 8);
    let lower = make_fragment(90.0, 400.0, 420.0, 16.0, 8); // 200pt gap ~keep
    let result = consolidate_adjacent_table_fragments(vec![upper, lower]);
    assert_eq!(result.len(), 2, "well-separated fragments stay distinct");
}

/// A table ruled between row *bands* (not every row) emits fragments
/// separated by a full inter-row pitch, not abutting. The default 3pt
/// tolerance leaves them split (dropping the short band to the >=3-row
/// guard); the row-height-scaled tolerance rejoins them. Models the
/// PMC8103272 Table-1 [3, 2] → [5] recovery.
#[test]
fn consolidate_with_tol_merges_row_pitch_separated_bands() {
    // Fragment with `extra` additional empty rows beyond make_fragment's one. ~keep
    let frag = |x, y, cols, rows: usize| {
        let mut t = make_fragment(x, y, 420.0, 16.0, cols);
        for _ in 1..rows {
            t.rows.push(TableRow::new(false));
        }
        t
    };
    // upper.bottom = 480; lower.top = 452 + 16 = 468 → 12pt gap (one pitch). ~keep
    let upper = frag(90.0, 480.0, 6, 3);
    let lower = frag(90.0, 452.0, 6, 2);
    // Default tolerance: bands stay split (this is the pre-fix behaviour). ~keep
    let split = consolidate_adjacent_table_fragments(vec![upper.clone(), lower.clone()]);
    assert_eq!(split.len(), 2, "3pt tolerance leaves row-pitch bands split");
    // Row-height-scaled tolerance (1.5 * ~16pt row height = 24 > 12pt gap): merge. ~keep
    let merged = consolidate_adjacent_table_fragments_with_tol(vec![upper, lower], 2.0, 24.0);
    assert_eq!(merged.len(), 1, "row-pitch bands rejoin under scaled tolerance");
    assert_eq!(merged[0].rows.len(), 5, "[3,2] bands rejoin into a 5-row table");
}

/// The scaled tolerance still refuses fragments that are farther apart
/// than a plausible single row pitch — two genuinely distinct grids.
#[test]
fn consolidate_with_tol_still_rejects_far_bands() {
    let upper = make_fragment(90.0, 600.0, 420.0, 16.0, 6);
    let lower = make_fragment(90.0, 400.0, 420.0, 16.0, 6);
    let merged = consolidate_adjacent_table_fragments_with_tol(vec![upper, lower], 2.0, 24.0);
    assert_eq!(merged.len(), 2, "a scaled tolerance is not an unbounded merge");
}

/// Fragments with different column counts must NOT merge even if
/// they sit adjacent vertically — they aren't a single logical table.
#[test]
fn consolidate_does_not_merge_different_col_counts() {
    let upper = make_fragment(90.0, 480.0, 420.0, 16.0, 8);
    let lower = make_fragment(90.0, 464.0, 420.0, 16.0, 5);
    let result = consolidate_adjacent_table_fragments(vec![upper, lower]);
    assert_eq!(result.len(), 2, "different col_count blocks merging");
}

/// Fragments at different x-positions must NOT merge — they're in
/// different columns of the page even if their Y ranges are adjacent.
#[test]
fn consolidate_does_not_merge_misaligned_x() {
    let upper = make_fragment(90.0, 480.0, 420.0, 16.0, 8);
    let lower = make_fragment(50.0, 464.0, 420.0, 16.0, 8);
    let result = consolidate_adjacent_table_fragments(vec![upper, lower]);
    assert_eq!(result.len(), 2, "misaligned-x blocks merging");
}

/// A chain of three+ adjacent fragments should chain-merge into one
/// multi-row table.  This chains 8 column-aligned
/// fragments → one 18-row table after consolidation.
#[test]
fn consolidate_chains_multiple_adjacent_fragments() {
    let f1 = make_fragment(90.0, 480.0, 420.0, 16.0, 8);
    let f2 = make_fragment(90.0, 464.0, 420.0, 16.0, 8);
    let f3 = make_fragment(90.0, 448.0, 420.0, 16.0, 8);
    let f4 = make_fragment(90.0, 432.0, 420.0, 16.0, 8);
    let merged = consolidate_adjacent_table_fragments(vec![f1, f2, f3, f4]);
    assert_eq!(merged.len(), 1, "chain of 4 adjacent fragments → 1 table");
    assert_eq!(merged[0].rows.len(), 4, "all rows preserved in chain merge");
}

/// Small vertical overlap (line-detector quirk) up to half the
/// smaller fragment's height is still considered adjacent.
#[test]
fn consolidate_tolerates_small_overlap() {
    // upper bottom = 480, lower top = 484 (4pt overlap, smaller_h = 16, half = 8) ~keep
    let upper = make_fragment(90.0, 480.0, 420.0, 16.0, 8);
    let lower = make_fragment(90.0, 468.0, 420.0, 16.0, 8);
    let merged = consolidate_adjacent_table_fragments(vec![upper, lower]);
    assert_eq!(merged.len(), 1, "small overlap (< ½ row) still merges");
}

/// The re-orientation moves the rows and the columns of a table and keeps every other field of it. A table
/// the closed-box flag marks stays marked. ~keep
#[test]
fn reorienting_a_rotated_table_keeps_its_closed_box_flag() {
    let (lines, spans) = rotated_grid_fixture(90.0);
    let mut tables = detect_tables_from_intersections(&spans, &lines, &rotated_grid_config());
    assert_eq!(tables.len(), 1, "expected exactly one detected table");
    let mut table = tables.remove(0);
    let columns_before = table.col_count;
    table.closed_box = true;
    let reoriented = reorient_table_to_rotated_frame(table);
    assert_ne!(reoriented.col_count, columns_before, "the table was rotated");
    assert!(reoriented.closed_box, "the flag survives the rotation");
}

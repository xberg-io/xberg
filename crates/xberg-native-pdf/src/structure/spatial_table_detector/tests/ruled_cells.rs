use super::*;

#[test]
fn row_spanning_cell_ignores_a_neighbours_one_sided_crossing() {
    // Left-hand description is split at y=20; its rule stops at x=40.
    // The alignment cell to its right is a single box from y=0 to y=40. ~keep
    let horizontal = vec![
        Edge {
            coord: 0.,
            start: 0.,
            end: 80.,
        },
        Edge {
            coord: 20.,
            start: 0.,
            end: 40.,
        },
        Edge {
            coord: 40.,
            start: 0.,
            end: 80.,
        },
    ];
    let vertical = vec![
        Edge {
            coord: 0.,
            start: 0.,
            end: 40.,
        },
        Edge {
            coord: 40.,
            start: 0.,
            end: 40.,
        },
        Edge {
            coord: 80.,
            start: 0.,
            end: 40.,
        },
    ];
    let points = find_intersections(&horizontal, &vertical);
    let cells = build_cells_from_intersections(&points, &horizontal, &vertical, &[]);
    assert!(
        cells
            .iter()
            .any(|c| c.x1 == 40. && c.x2 == 80. && c.y1 == 0. && c.y2 == 40.),
        "{cells:?}"
    );
    assert_eq!(cells.len(), 3);
}

#[test]
fn later_closing_corners_do_not_bridge_separate_boxes() {
    let horizontal = vec![
        Edge {
            coord: 0.,
            start: 0.,
            end: 20.,
        },
        Edge {
            coord: 10.,
            start: 0.,
            end: 20.,
        },
        Edge {
            coord: 40.,
            start: 0.,
            end: 20.,
        },
        Edge {
            coord: 0.,
            start: 40.,
            end: 60.,
        },
        Edge {
            coord: 40.,
            start: 40.,
            end: 60.,
        },
    ];
    let vertical: Vec<_> = [0., 20., 40., 60.]
        .into_iter()
        .map(|coord| Edge {
            coord,
            start: 0.,
            end: 40.,
        })
        .collect();
    let points = find_intersections(&horizontal, &vertical);
    let cells = build_cells_from_intersections(&points, &horizontal, &vertical, &[]);
    assert!(
        !cells
            .iter()
            .any(|cell| cell.x1 == 20. && cell.x2 == 40. && cell.y1 == 0.),
        "{cells:?}"
    );
}

#[test]
fn cell_search_does_not_skip_a_rule_entering_its_interior() {
    let horizontal = vec![
        Edge {
            coord: 0.,
            start: 0.,
            end: 80.,
        },
        Edge {
            coord: 20.,
            start: 0.,
            end: 30.,
        },
        Edge {
            coord: 40.,
            start: 0.,
            end: 80.,
        },
    ];
    let vertical = vec![
        Edge {
            coord: 0.,
            start: 0.,
            end: 40.,
        },
        Edge {
            coord: 80.,
            start: 0.,
            end: 40.,
        },
    ];
    let points = find_intersections(&horizontal, &vertical);
    let cells = build_cells_from_intersections(&points, &horizontal, &vertical, &[]);
    assert!(
        !cells
            .iter()
            .any(|cell| cell.x1 == 0. && cell.y1 == 0. && cell.x2 == 80. && cell.y2 == 40.),
        "{cells:?}"
    );
}

#[test]
fn a_divider_stopping_inside_a_closed_box_does_not_split_it() {
    let points = [
        Intersection { x: 0., y: 0. },
        Intersection { x: 40., y: 0. },
        Intersection { x: 80., y: 0. },
        Intersection { x: 0., y: 20. },
        Intersection { x: 80., y: 20. },
    ];
    let h = [
        Edge {
            coord: 0.,
            start: 0.,
            end: 80.,
        },
        Edge {
            coord: 20.,
            start: 0.,
            end: 80.,
        },
    ];
    let v = [
        Edge {
            coord: 0.,
            start: 0.,
            end: 20.,
        },
        Edge {
            coord: 40.,
            start: 0.,
            end: 10.,
        },
        Edge {
            coord: 80.,
            start: 0.,
            end: 20.,
        },
    ];
    // The divider at x = 40 rises from the lower rule and stops inside the box: the box is one closed-box cell.
    let cells = build_cells_from_intersections(&points, &h, &v, &[]);
    assert_eq!(cells.len(), 1, "{cells:?}");
    let cell = cells[0];
    assert!(
        cell.closed_box && cell.x1 == 0. && cell.x2 == 80. && cell.y1 == 0. && cell.y2 == 20.,
        "{cells:?}"
    );
}

#[test]
fn farther_corners_above_the_nearest_crossing_are_not_header_cells() {
    let points = [
        Intersection { x: 0., y: 0. },
        Intersection { x: 40., y: 0. },
        Intersection { x: 80., y: 0. },
        Intersection { x: 0., y: 20. },
        Intersection { x: 40., y: 20. },
        Intersection { x: 80., y: 20. },
    ];
    let h = [0., 20.].map(|coord| Edge {
        coord,
        start: 0.,
        end: 80.,
    });
    let v = [0., 40., 80.].map(|coord| Edge {
        coord,
        start: 0.,
        end: 20.,
    });
    let cells = build_cells_from_intersections(&points, &h, &v, &[]);
    assert!(!cells.iter().any(|cell| cell.x1 == 0. && cell.x2 == 80.), "{cells:?}");
    assert!(cells.iter().all(|cell| !cell.closed_box), "{cells:?}");
}

#[test]
fn a_single_ruled_header_row_does_not_claim_the_unruled_body() {
    let mut cells: Vec<_> = (0..6)
        .map(|column| IntersectionCell {
            x1: column as f32 * 20.,
            y1: 0.,
            x2: (column + 1) as f32 * 20.,
            y2: 20.,
            closed_box: false,
        })
        .collect();
    cells.push(IntersectionCell {
        x1: 0.,
        y1: 20.,
        x2: 120.,
        y2: 40.,
        closed_box: false,
    });
    let groups = attach_spanning_headers(&cells, group_cells_into_tables(&cells), 6);
    assert_eq!(groups.len(), 2);
}

#[test]
fn rules_running_past_the_column_rules_close_the_stub_and_last_columns() {
    let lines = interior_ruled_table(false);
    let spans = interior_ruled_table_text(true);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].xs.first().copied(), Some(45.));
    assert_eq!(groups[0].xs.last().copied(), Some(567.));
    assert_eq!(groups[0].num_cols, 5, "stub, three value columns and the last column");
}

/// 2026-14578 table 7: a header band drawn on its own rules closes its open stub and last columns;
/// the one-row grid that gives is replaced by the line cluster that reads the body under it.
#[test]
fn a_single_ruled_band_closes_its_open_columns() {
    use crate::elements::PathContent;
    let mut lines = vec![
        PathContent::line(45., 400., 567., 400.),
        PathContent::line(45., 360., 567., 360.),
    ];
    lines.extend([389., 464., 500., 535.].map(|x| PathContent::line(x, 360., x, 400.)));
    let spans = vec![
        create_test_span("Stock", 150., 380., 25., 9.),
        create_test_span("669", 420., 380., 15., 9.),
        create_test_span("0.04", 470., 380., 18., 9.),
        create_test_span("PBR", 545., 380., 18., 9.),
    ];

    let mut closed: Vec<f32> = open_edges(&lines, &spans).iter().map(|edge| edge.coord).collect();
    closed.sort_by(|a, b| a.total_cmp(b));
    assert_eq!(closed, [45., 567.]);
}

/// IRS Publication 15-T: one column rule splits a MARRIED half from a SINGLE half, and each half
/// holds unruled value columns. Closing the outer edges would fuse each half into one cell.
#[test]
fn a_single_column_rule_over_halves_with_text_columns_adds_no_open_column_edge() {
    let mut spans = vec![
        create_test_span("MARRIED", 100., 385., 40., 9.),
        create_test_span("SINGLE", 400., 385., 40., 9.),
    ];
    for (offset, value) in [(0., "$0"), (50., "$329"), (100., "$0.00"), (150., "0%"), (200., "$0")] {
        spans.push(create_test_span(value, 60. + offset, 355., 30., 9.));
        spans.push(create_test_span(value, 320. + offset, 355., 30., 9.));
    }
    assert!(open_edges(&single_divider_table(), &spans).is_empty());
}

/// A term | definition table with one divider and horizontal rules but no frame still gets its
/// two columns: each strip holds one run of text per line.
#[test]
fn a_single_column_rule_over_two_plain_columns_still_closes_both_outer_columns() {
    let spans = vec![
        create_test_span("Term", 60., 385., 30., 9.),
        create_test_span("Definition", 330., 385., 60., 9.),
        create_test_span("alpha", 60., 355., 30., 9.),
        create_test_span("the first letter", 330., 355., 90., 9.),
    ];
    assert_eq!(open_edges(&single_divider_table(), &spans).len(), 2);
}

#[test]
fn one_shared_grid_serves_configs_with_different_column_bounds() {
    let lines = interior_ruled_table(false);
    let spans = interior_ruled_table_text(true);
    let centers = horizontal_text_centers(&spans);
    let too_narrow = TableDetectionConfig {
        max_table_columns: 4,
        ..ruled_grid_config()
    };
    let shared = SharedLineGeometry::default();

    for (config, expected_groups) in [(ruled_grid_config(), 1), (too_narrow, 0), (ruled_grid_config(), 1)] {
        let (alone, alone_v_edges, alone_intersections) = build_grid_from_lines(&lines, &spans, &centers, &config);
        let grid = shared.grid(&spans, &lines);
        let sharing = table_groups_from_cells(grid, &config);

        assert_eq!(sharing.len(), expected_groups);
        assert_eq!(format!("{sharing:?}"), format!("{alone:?}"));
        assert_eq!(format!("{:?}", grid.v_edges), format!("{alone_v_edges:?}"));
        assert_eq!(grid.cells_are_intersections, alone_intersections);
    }
}

#[test]
fn a_drawn_frame_adds_no_open_column_edge() {
    let (mut h_edges, mut v_edges) = extract_edges(&interior_ruled_table(true));
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);

    assert!(open_outer_column_edges(&h_edges, &v_edges, &interior_ruled_table_text(true)).is_empty());
}

/// The mixed-tier header fixtures (`pdf_mixed_ruled_tiers`): the frame is drawn, but the body
/// rules start 4pt inside it, so the frame line lies just past their ends. An edge at the
/// rules' end cut a sliver column off the frame and the label row lost its header role.
#[test]
fn rules_stopping_short_of_a_drawn_frame_add_no_open_column_edge() {
    use crate::elements::PathContent;
    let mut lines = vec![
        PathContent::line(49., 400., 563., 400.),
        PathContent::line(49., 380., 563., 380.),
        PathContent::line(45., 300., 567., 300.),
    ];
    lines.extend(
        [45., 389., 464., 500., 535., 567.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);
    let spans = interior_ruled_table_text(true);

    assert!(open_outer_column_edges(&h_edges, &v_edges, &spans).is_empty());
}

/// #3538: the bottom rule crosses the frame and the other rules stop 4pt inside it. The short
/// rules run on to the frame, so every band keeps its stub and last cells.
#[test]
fn rules_stopping_short_of_a_crossed_frame_keep_the_outer_columns() {
    use crate::elements::PathContent;
    let mut lines: Vec<PathContent> = [400., 380., 340.]
        .iter()
        .map(|&y| PathContent::line(49., y, 563., y))
        .collect();
    lines.push(PathContent::line(45., 300., 567., 300.));
    lines.extend(
        [45., 140., 240., 340., 440., 567.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    let spans = interior_ruled_table_text(true);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].xs, [45., 140., 240., 340., 440., 567.]);
    assert_eq!(groups[0].ys, [300., 340., 380., 400.]);
    assert_eq!(groups[0].cells.len(), 15, "five columns in each of the three bands");
}

/// A page border 10pt outside a table whose rules stop short of it is crossed by a border rule
/// that crosses only a segment elsewhere on the page at a column's x, never by the table's own
/// rules, so the rules are not run on to the border and the grid keeps the rule ends.
#[test]
fn a_page_border_crossed_only_beside_a_column_x_is_not_a_crossed_frame() {
    use crate::elements::PathContent;
    let mut lines: Vec<PathContent> = [400., 380., 300.]
        .iter()
        .map(|&y| PathContent::line(45., y, 567., y))
        .collect();
    lines.extend(
        [389., 464., 500., 535.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    lines.extend([
        PathContent::line(35., 20., 35., 780.),
        PathContent::line(577., 20., 577., 780.),
        PathContent::line(35., 780., 577., 780.),
        PathContent::line(389., 700., 389., 780.),
    ]);
    let spans = interior_ruled_table_text(true);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].xs.first().copied(), Some(45.));
    assert_eq!(groups[0].xs.last().copied(), Some(567.));
}

/// The bottom rule runs 5pt past both frame lines: it reaches the frame, so the rules that stop
/// short of it are still run on to it.
#[test]
fn a_rule_overhanging_the_frame_counts_as_reaching_it() {
    use crate::elements::PathContent;
    let mut lines: Vec<PathContent> = [400., 380., 340.]
        .iter()
        .map(|&y| PathContent::line(49., y, 563., y))
        .collect();
    lines.push(PathContent::line(40., 300., 572., 300.));
    lines.extend(
        [45., 140., 240., 340., 440., 567.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    let spans = interior_ruled_table_text(true);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].xs, [45., 140., 240., 340., 440., 567.]);
    assert_eq!(groups[0].cells.len(), 15, "five columns in each of the three bands");
}

/// The rules stop 4pt inside the left frame line and run 5pt past the right one: their right
/// ends still pick out the frame, so the stub column is kept.
#[test]
fn rules_short_of_one_frame_line_and_past_the_other_keep_the_stub() {
    use crate::elements::PathContent;
    let mut lines: Vec<PathContent> = [400., 380., 340.]
        .iter()
        .map(|&y| PathContent::line(49., y, 572., y))
        .collect();
    lines.push(PathContent::line(45., 300., 572., 300.));
    lines.extend(
        [45., 140., 240., 340., 440., 567.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    let spans = interior_ruled_table_text(true);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].xs, [45., 140., 240., 340., 440., 567.]);
    assert_eq!(groups[0].cells.len(), 15, "five columns in each of the three bands");
}

/// The bottom rule runs 2.5pt past the left frame line, and a short segment stands 1.5pt beyond
/// that end: the rule still reaches the frame line it runs past, not the nearer segment.
#[test]
fn a_rule_past_the_frame_reaches_it_beside_a_nearer_segment() {
    use crate::elements::PathContent;
    let mut lines: Vec<PathContent> = [400., 380., 340.]
        .iter()
        .map(|&y| PathContent::line(49., y, 563., y))
        .collect();
    lines.push(PathContent::line(42.5, 300., 572., 300.));
    lines.push(PathContent::line(41., 290., 41., 310.));
    lines.extend(
        [45., 140., 240., 340., 440., 567.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);

    run_inset_rules_on_to_crossed_frame(&mut h_edges, &v_edges);

    let mut inset_rules: Vec<(f32, f32, f32)> = h_edges
        .iter()
        .filter(|rule| rule.coord > 300.)
        .map(|rule| (rule.coord, rule.start, rule.end))
        .collect();
    inset_rules.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(inset_rules, [(340., 45., 567.), (380., 45., 567.), (400., 45., 567.)]);
}

/// Two tiers with dividers of their own: the header rule stops 4pt inside the frame, and a body
/// rule ends 75pt short of the right frame line. That body rule crosses none of the header's
/// dividers, but it lies between the frame lines, so the frame does not close every band and the
/// header rule is not run on to it.
#[test]
fn a_tier_rule_ending_far_short_of_the_frame_blocks_the_other_tier() {
    use crate::elements::PathContent;
    let lines = vec![
        PathContent::line(64., 680., 356., 680.),
        PathContent::line(60., 650., 360., 650.),
        PathContent::line(64., 620., 285., 620.),
        PathContent::line(60., 530., 360., 530.),
        PathContent::line(60., 530., 60., 680.),
        PathContent::line(360., 530., 360., 680.),
        PathContent::line(160., 650., 160., 680.),
        PathContent::line(260., 530., 260., 650.),
    ];
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);
    let before: Vec<(f32, f32)> = h_edges.iter().map(|rule| (rule.start, rule.end)).collect();

    run_inset_rules_on_to_crossed_frame(&mut h_edges, &v_edges);

    assert_eq!(
        h_edges.iter().map(|rule| (rule.start, rule.end)).collect::<Vec<_>>(),
        before
    );
}

/// The `pdf_mixed_ruled_tiers` header fixtures: the lower body rules end 75pt short of the
/// right frame line, so the frame does not close every band and no rule is run on to it.
#[test]
fn rules_ending_far_short_of_one_frame_line_are_not_run_on_to_the_frame() {
    use crate::elements::PathContent;
    let mut lines = vec![
        PathContent::line(64., 680., 356., 680.),
        PathContent::line(64., 650., 356., 650.),
        PathContent::line(64., 620., 285., 620.),
        PathContent::line(60., 530., 360., 530.),
    ];
    lines.extend(
        [60., 160., 260., 360.]
            .iter()
            .map(|&x| PathContent::line(x, 530., x, 680.)),
    );
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);
    let before: Vec<(f32, f32)> = h_edges.iter().map(|rule| (rule.start, rule.end)).collect();

    run_inset_rules_on_to_crossed_frame(&mut h_edges, &v_edges);

    assert_eq!(
        h_edges.iter().map(|rule| (rule.start, rule.end)).collect::<Vec<_>>(),
        before
    );
}

/// A page border 10pt outside an interior-ruled table is crossed only by its own rules, never
/// by the table's, so it does not close the table's open outer columns.
#[test]
fn a_page_border_beyond_the_rule_ends_keeps_the_open_columns() {
    use crate::elements::PathContent;
    let mut lines = interior_ruled_table(false);
    lines.extend([
        PathContent::line(35., 20., 35., 780.),
        PathContent::line(577., 20., 577., 780.),
        PathContent::line(35., 20., 577., 20.),
        PathContent::line(35., 780., 577., 780.),
    ]);
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);

    let mut edges: Vec<f32> = open_outer_column_edges(&h_edges, &v_edges, &interior_ruled_table_text(true))
        .iter()
        .map(|edge| edge.coord)
        .collect();
    edges.sort_by(f32::total_cmp);

    assert_eq!(edges, [45., 567.]);
}

/// A segment at a column rule's x elsewhere on the page is a different edge: a page-border rule
/// crossing it and the border does not make the border a frame of this table.
#[test]
fn a_segment_at_a_column_x_outside_the_table_does_not_close_its_open_columns() {
    use crate::elements::PathContent;
    let mut lines = interior_ruled_table(false);
    lines.extend([
        PathContent::line(35., 20., 35., 780.),
        PathContent::line(577., 20., 577., 780.),
        PathContent::line(35., 780., 577., 780.),
        PathContent::line(389., 700., 389., 780.),
    ]);
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);

    let mut edges: Vec<f32> = open_outer_column_edges(&h_edges, &v_edges, &interior_ruled_table_text(true))
        .iter()
        .map(|edge| edge.coord)
        .collect();
    edges.sort_by(f32::total_cmp);

    assert_eq!(edges, [45., 567.]);
}

/// Every rule stops 4pt inside the frame, so no rule crosses the frame lines and they form
/// no grid boundary: the rules' ends must stay the outer column edges, or the stub and last
/// columns fall out of the grid.
#[test]
fn rules_stopping_short_of_an_uncrossed_frame_keep_the_outer_columns() {
    use crate::elements::PathContent;
    let mut lines: Vec<PathContent> = [400., 380., 300.]
        .iter()
        .map(|&y| PathContent::line(49., y, 563., y))
        .collect();
    lines.extend(
        [45., 389., 464., 500., 535., 567.]
            .iter()
            .map(|&x| PathContent::line(x, 300., x, 400.)),
    );
    let spans = interior_ruled_table_text(true);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].xs.first().copied(), Some(49.));
    assert_eq!(groups[0].xs.last().copied(), Some(563.));
    assert_eq!(groups[0].num_cols, 5, "stub, three value columns and the last column");
}

/// 2026-13845 tables 2 and 3: a year band over the value columns has its own column rules, so
/// its outermost rule stands inside the body's. The last year (`2031`) sat in the open strip
/// and was lost from the header row; the header line then failed the carried-text test and
/// was emitted again as prose. The closing edge must span the year band as well as the body.
#[test]
fn the_open_column_edge_spans_a_header_band_with_its_own_column_rules() {
    use crate::elements::PathContent;
    let mut lines = vec![
        PathContent::line(45., 400., 567., 400.),
        PathContent::line(45., 380., 567., 380.),
        PathContent::line(45., 300., 567., 300.),
        PathContent::line(300., 380., 300., 400.),
    ];
    lines.extend([142., 389., 464., 535.].map(|x| PathContent::line(x, 300., x, 380.)));
    let spans = vec![
        create_test_span("County subarea", 60., 385., 70., 9.),
        create_test_span("2026", 210., 385., 20., 9.),
        create_test_span("2031", 480., 385., 20., 9.),
        create_test_span("4.5", 545., 355., 12., 9.),
    ];
    let (mut h_edges, mut v_edges) = extract_edges(&lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);

    let edges = open_outer_column_edges(&h_edges, &v_edges, &spans);

    let right = edges.iter().find(|edge| (edge.coord - 567.).abs() <= SNAP_TOL);
    assert!(
        right.is_some_and(|edge| edge.start <= 300. && edge.end >= 400.),
        "{edges:?}"
    );
}

#[test]
fn rules_overhanging_an_empty_strip_add_no_column() {
    let lines = interior_ruled_table(false);
    let spans = interior_ruled_table_text(false);

    let (groups, _, _) = build_grid_from_lines(&lines, &spans, &horizontal_text_centers(&spans), &ruled_grid_config());

    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].num_cols, 3, "only the ruled value columns");
}

#[test]
fn a_rule_of_another_section_adds_no_column_to_a_projected_grid() {
    use crate::elements::PathContent;
    // Two column rules run inside the ruled band; a third hangs from the band's lower rule
    // into the section below, touching the band's edge but never entering it. ~keep
    let lines = vec![
        PathContent::line(50., 400., 560., 400.),
        PathContent::line(50., 720., 560., 720.),
        PathContent::line(218., 430., 218., 719.),
        PathContent::line(394., 430., 394., 719.),
        PathContent::line(306., 110., 306., 399.),
    ];
    let (groups, _, _) = build_grid_from_lines(&lines, &[], &[], &ruled_grid_config());
    assert!(
        groups.is_empty(),
        "the lone in-band column pair is one column: {groups:?}"
    );
}

#[test]
fn rules_wholly_below_every_horizontal_rule_still_project_columns() {
    use crate::elements::PathContent;
    let lines = vec![
        PathContent::line(0., 400., 300., 400.),
        PathContent::line(0., 380., 300., 380.),
        PathContent::line(50., 100., 50., 370.),
        PathContent::line(150., 100., 150., 370.),
        PathContent::line(250., 100., 250., 370.),
    ];
    let (groups, _, _) = build_grid_from_lines(&lines, &[], &[], &ruled_grid_config());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].num_cols, 2);
}

#[test]
fn sparse_header_boxes_do_not_form_a_new_table() {
    let cells = [
        IntersectionCell {
            x1: 0.,
            y1: 20.,
            x2: 80.,
            y2: 40.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 0.,
            y1: 0.,
            x2: 40.,
            y2: 20.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.,
            y1: 0.,
            x2: 80.,
            y2: 20.,
            closed_box: false,
        },
    ];
    let groups = attach_spanning_headers(&cells, group_cells_into_tables(&cells), 6);
    assert_eq!(groups.len(), 2);
}

#[test]
fn inset_fills_do_not_add_columns_inside_a_ruled_band() {
    use crate::elements::PathContent;
    let mut fill = PathContent::rect(4., 0.5, 72., 19.);
    fill.stroke_color = None;
    fill.fill_color = Some(Color::black());
    let rules = vec![
        PathContent::line(0., 0., 80., 0.),
        PathContent::line(0., 20., 80., 20.),
        PathContent::line(0., 0., 0., 20.),
        PathContent::line(80., 0., 80., 20.),
    ];
    let mut outer = PathContent::rect(0., 0., 80., 20.);
    outer.stroke_color = None;
    outer.fill_color = Some(Color::black());
    let mut shaded = rules.clone();
    shaded.extend([outer, fill.clone()]);
    let (mut h, mut v) = extract_edges(&shaded);
    snap_and_merge(&mut h);
    snap_and_merge(&mut v);
    assert_eq!(h.len(), 2);
    assert_eq!(v.len(), 2);
    // A fill without a matching outer background is not assumed decorative.
    let mut single_fill = rules.clone();
    single_fill.push(fill.clone());
    let (h, v) = extract_edges(&single_fill);
    assert_eq!(h.len(), 4);
    assert_eq!(v.len(), 4);
    // Fills remain evidence when the sides of the row are not ruled.
    let (h, v) = extract_edges(&[rules[0].clone(), rules[1].clone(), fill.clone()]);
    assert_eq!(h.len(), 4);
    assert_eq!(v.len(), 2);
    // A stroked inner box is real geometry, even inside a ruled band.
    fill.stroke_color = Some(Color::black());
    let mut boxed = rules;
    boxed.push(fill);
    let (h, v) = extract_edges(&boxed);
    assert_eq!(h.len(), 4);
    assert_eq!(v.len(), 4);
}

#[test]
fn spanning_header_stays_in_body_group() {
    let cells = [
        IntersectionCell {
            x1: 0.,
            y1: 40.,
            x2: 80.,
            y2: 60.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 0.,
            y1: 0.,
            x2: 40.,
            y2: 20.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.,
            y1: 0.,
            x2: 80.,
            y2: 20.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 0.,
            y1: 20.,
            x2: 40.,
            y2: 40.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.,
            y1: 20.,
            x2: 80.,
            y2: 40.,
            closed_box: false,
        },
    ];
    let groups = attach_spanning_headers(&cells, group_cells_into_tables(&cells), 2);
    assert_eq!(groups.len(), 1, "{groups:?}");
}

#[test]
fn unrelated_cells_stay_separate_after_header_attachment() {
    // A full two-row body clears the attachment guards. Using isolated cells
    // here would skip the new attachment logic and only test old grouping.
    let body: Vec<_> = (0..2)
        .flat_map(|row| {
            (0..3).map(move |column| IntersectionCell {
                x1: column as f32 * 40.,
                y1: row as f32 * 20.,
                x2: (column + 1) as f32 * 40.,
                y2: (row + 1) as f32 * 20.,
                closed_box: false,
            })
        })
        .collect();
    for (case, candidate) in [
        (
            "gap",
            IntersectionCell {
                x1: 0.,
                y1: 50.,
                x2: 120.,
                y2: 70.,
                closed_box: false,
            },
        ),
        (
            "corner",
            IntersectionCell {
                x1: 120.,
                y1: 40.,
                x2: 160.,
                y2: 60.,
                closed_box: false,
            },
        ),
    ] {
        let mut cells = body.clone();
        cells.push(candidate);
        let groups = attach_spanning_headers(&cells, group_cells_into_tables(&cells), 6);
        assert_eq!(groups, vec![vec![0, 1, 2, 3, 4, 5], vec![6]], "{case}");
    }
}

#[test]
fn header_cell_search_skips_nonclosing_inner_corner() {
    let points = [
        Intersection { x: 0., y: 0. },
        Intersection { x: 40., y: 0. },
        Intersection { x: 80., y: 0. },
        Intersection { x: 0., y: 20. },
        Intersection { x: 80., y: 20. },
    ];
    let h = [
        Edge {
            coord: 0.,
            start: 0.,
            end: 80.,
        },
        Edge {
            coord: 20.,
            start: 0.,
            end: 80.,
        },
    ];
    let v = [
        Edge {
            coord: 0.,
            start: 0.,
            end: 20.,
        },
        Edge {
            coord: 40.,
            start: -20.,
            end: 0.,
        },
        Edge {
            coord: 80.,
            start: 0.,
            end: 20.,
        },
    ];
    let cells = build_cells_from_intersections(&points, &h, &v, &[]);
    assert!(
        cells
            .iter()
            .any(|c| c.x1 == 0. && c.x2 == 80. && c.y1 == 0. && c.y2 == 20.),
        "{cells:?}"
    );
}

#[test]
fn rowspan_preserves_label_once_and_rejects_outside_text() {
    let cells = [
        IntersectionCell {
            x1: 0.,
            y1: 0.,
            x2: 40.,
            y2: 40.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.,
            y1: 0.,
            x2: 80.,
            y2: 20.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.,
            y1: 20.,
            x2: 80.,
            y2: 40.,
            closed_box: false,
        },
    ];
    let spans = [
        create_test_span("Label", 5., 28., 20., 6.),
        create_test_span("Outside", 5., 50., 20., 6.),
    ];
    let edges = [Edge {
        coord: 40.,
        start: 0.,
        end: 40.,
    }];
    let AssignedIntersectionRows { rows, .. } =
        assign_spans_to_intersection_grid(&cells, &[0., 40., 80.], &[0., 20., 40.], 2, &spans, &edges, true).unwrap();
    let texts: Vec<_> = rows.iter().flat_map(|r| &r.cells).map(|c| c.text.as_str()).collect();
    assert_eq!(texts.iter().filter(|&&t| t == "Label").count(), 1, "{texts:?}");
    assert!(!texts.iter().any(|t| t.contains("Outside")));
}

#[test]
fn colspan_preserves_off_center_header_once() {
    let cells = [
        IntersectionCell {
            x1: 0.,
            y1: 20.,
            x2: 80.,
            y2: 40.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 0.,
            y1: 0.,
            x2: 40.,
            y2: 20.,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.,
            y1: 0.,
            x2: 80.,
            y2: 20.,
            closed_box: false,
        },
    ];
    let spans = [create_test_span("Heading", 50., 28., 20., 6.)];
    let edges = [Edge {
        coord: 40.,
        start: 0.,
        end: 20.,
    }];
    let AssignedIntersectionRows { rows, .. } =
        assign_spans_to_intersection_grid(&cells, &[0., 40., 80.], &[0., 20., 40.], 2, &spans, &edges, true).unwrap();
    assert_eq!(
        rows.iter()
            .flat_map(|r| &r.cells)
            .filter(|c| c.text == "Heading")
            .count(),
        1
    );
}

#[test]
fn grid_has_cell_skips_cell_with_reversed_boundaries() {
    // y1/y2 are reversed relative to `ys`, so boundary_index resolves bottom > top;
    // this must be skipped rather than panic on `grid_has_cell[bottom..top]`.
    let cells = [IntersectionCell {
        x1: 0.,
        y1: 40.,
        x2: 40.,
        y2: 0.,
        closed_box: false,
    }];
    let result = assign_spans_to_intersection_grid(&cells, &[0., 40., 80.], &[0., 20., 40.], 2, &[], &[], true);
    assert!(result.is_some(), "malformed cell geometry must not panic");
}

#[test]
fn test_is_numeric_cell() {
    for ok in ["0.69", "100", "-1.2", "52%", "0", "1.00", "\u{2212}3.5"] {
        assert!(is_numeric_cell(ok), "{ok:?} should be numeric");
    }
    for no in ["Ours", "GLUE", "v3", "1e9", "0.6.6", "", "12345678.9", "p<0.05"] {
        assert!(!is_numeric_cell(no), "{no:?} should NOT be numeric");
    }
}

#[test]
fn grid_interval_prefers_exact_side_near_internal_boundary() {
    let boundaries = [0.0, 40.0, 70.0, 100.0];

    assert_eq!(grid_interval_for_point(68.5, &boundaries), Some(1));
    assert_eq!(grid_interval_for_point(71.0, &boundaries), Some(2));
    assert_eq!(grid_interval_for_point(70.0, &boundaries), Some(2));
    assert_eq!(grid_interval_for_point(-2.0, &boundaries), Some(0));
    assert_eq!(grid_interval_for_point(102.0, &boundaries), Some(2));
    assert_eq!(grid_interval_for_point(104.0, &boundaries), None);
}

#[test]
fn intersection_grid_keeps_superscripts_and_boundary_text_in_their_cells() {
    let group_cells = [
        IntersectionCell {
            x1: 0.0,
            y1: 0.0,
            x2: 40.0,
            y2: 20.0,
            closed_box: false,
        },
        IntersectionCell {
            x1: 40.0,
            y1: 0.0,
            x2: 70.0,
            y2: 20.0,
            closed_box: false,
        },
        IntersectionCell {
            x1: 70.0,
            y1: 0.0,
            x2: 100.0,
            y2: 20.0,
            closed_box: false,
        },
    ];
    let spans = vec![
        create_test_span("273", 10.0, 5.0, 27.0, 10.0),
        create_test_span("1", 37.0, 5.0, 2.0, 6.0),
        create_test_span("83", 45.0, 5.0, 21.0, 10.0),
        create_test_span("2", 66.0, 5.0, 2.0, 6.0),
        create_test_span("Europe", 66.0, 5.0, 10.0, 10.0),
    ];
    // A real ruled grid: column dividers span the row's full height, so
    // `band_column_groups` must not merge any of the three columns.
    let v_edges = [
        Edge {
            coord: 40.0,
            start: 0.0,
            end: 20.0,
        },
        Edge {
            coord: 70.0,
            start: 0.0,
            end: 20.0,
        },
    ];

    let AssignedIntersectionRows { rows, .. } = assign_spans_to_intersection_grid(
        &group_cells,
        &[0.0, 40.0, 70.0, 100.0],
        &[0.0, 20.0],
        3,
        &spans,
        &v_edges,
        true,
    )
    .expect("synthetic grid should be valid");

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].cells[0].text, "2731");
    assert_eq!(rows[0].cells[1].text, "832");
    assert_eq!(rows[0].cells[2].text, "Europe");
}

// xberg-io/xberg#1580: an unruled full-width strip (a section heading) stacked between
// two ruled 3-column bands is still cut at the ruled bands' column positions, because its
// four corners exist as crossings (the neighbours' V rules happen to end on the strip's own
// H rules) even though no V rule actually runs through the strip. Geometry matches the
// issue's own reproducer: `xs = [44.8, 289.2, 317.6, 551.5]`, unruled band `y[465.4, 525.9]`.
#[test]
fn unruled_band_between_ruled_bands_is_not_cut_at_phantom_columns() {
    let group_cells = [
        // Ruled band y[525.9, 585.9]: real column dividers at x=289.2 and x=317.6.
        IntersectionCell {
            x1: 44.8,
            y1: 525.9,
            x2: 289.2,
            y2: 585.9,
            closed_box: false,
        },
        IntersectionCell {
            x1: 289.2,
            y1: 525.9,
            x2: 317.6,
            y2: 585.9,
            closed_box: false,
        },
        IntersectionCell {
            x1: 317.6,
            y1: 525.9,
            x2: 551.5,
            y2: 585.9,
            closed_box: false,
        },
        // Unruled band y[465.4, 525.9]: same corner grid, but no V rule spans it — the
        // corners only exist because the ruled band above terminates its dividers there.
        IntersectionCell {
            x1: 44.8,
            y1: 465.4,
            x2: 289.2,
            y2: 525.9,
            closed_box: false,
        },
        IntersectionCell {
            x1: 289.2,
            y1: 465.4,
            x2: 317.6,
            y2: 525.9,
            closed_box: false,
        },
        IntersectionCell {
            x1: 317.6,
            y1: 465.4,
            x2: 551.5,
            y2: 525.9,
            closed_box: false,
        },
    ];
    let xs = [44.8, 289.2, 317.6, 551.5];
    let ys = [465.4, 525.9, 585.9];

    // Ruled-band control row: one short word per column.
    let mut spans = vec![
        create_test_span("A", 140.0, 545.0, 20.0, 15.0),
        create_test_span("B", 295.0, 545.0, 15.0, 15.0),
        create_test_span("C", 400.0, 545.0, 20.0, 15.0),
    ];
    // Unruled heading strip: one continuous line, but the source spans happen to land at
    // the same X positions as the ruled band's columns above — exactly what the issue
    // reports for "8.2.7 Geen warmwater (alleen bij toepassing indirect gestookte boiler)".
    spans.extend([
        create_test_span(
            "8.2.7 Geen warmwater (alleen bij toepassing indirect",
            60.0,
            490.0,
            220.0,
            15.0,
        ),
        create_test_span("gest", 295.0, 490.0, 20.0, 15.0),
        create_test_span("ookte boiler)", 400.0, 490.0, 60.0, 15.0),
    ]);

    // The internal column dividers (x=289.2, x=317.6) span only the ruled band's height
    // [525.9, 585.9] — they terminate exactly where the unruled strip begins, which is
    // the geometry the issue reports (`build_grid_from_lines` would produce edges shaped
    // like this: rules that end on the strip's own H rules, never crossing the strip).
    let v_edges = [
        Edge {
            coord: 289.2,
            start: 525.9,
            end: 585.9,
        },
        Edge {
            coord: 317.6,
            start: 525.9,
            end: 585.9,
        },
    ];

    let AssignedIntersectionRows { rows, .. } =
        assign_spans_to_intersection_grid(&group_cells, &xs, &ys, 3, &spans, &v_edges, true)
            .expect("synthetic grid should be valid");

    assert_eq!(rows.len(), 2);
    let ruled_row = &rows[0];
    let unruled_row = &rows[1];

    // Control: the ruled band keeps its three columns.
    assert_eq!(ruled_row.cells.len(), 3, "ruled band must keep its three columns");
    assert_eq!(ruled_row.cells[0].text, "A");
    assert_eq!(ruled_row.cells[1].text, "B");
    assert_eq!(ruled_row.cells[2].text, "C");

    // Fix target: the unruled strip is one cell, not cut at the ruled band's column x's.
    let unruled_texts: Vec<&str> = unruled_row.cells.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(
        unruled_texts.len(),
        1,
        "unruled band must not be split at phantom column positions, got {unruled_texts:?}"
    );
    assert!(
        unruled_texts[0].contains("gest"),
        "heading text should be reassembled as one run, got {unruled_texts:?}"
    );
}

// xberg-io/xberg#1588: `BAND_RULE_SPAN_TOL` answers a CONTAINMENT question ("does this V
// edge actually run through the band?"), not the IDENTITY question `SNAP_TOL` answers
// ("are these two coordinates the same coordinate?"). Reusing `SNAP_TOL` (3.0) let an edge
// fall up to 3pt short of the band at each end and still count as a drawn boundary.
#[test]
fn should_not_count_a_rule_that_stops_short_of_the_band_as_a_boundary() {
    let xs = [0.0, 40.0, 80.0];
    let (y_lo, y_hi) = (0.0, 20.0);
    let num_cols = 2;

    // The divider at x=40.0 stops 2pt short of the band at each end: within the old
    // `SNAP_TOL` (3.0) reuse, so it was wrongly counted as spanning; outside the fixed
    // 1.0 containment tolerance, so it must no longer count.
    let v_edges = [Edge {
        coord: 40.0,
        start: y_lo + 2.0,
        end: y_hi - 2.0,
    }];

    let groups = band_column_groups(&xs, y_lo, y_hi, num_cols, &v_edges, true);

    assert_eq!(
        groups,
        vec![(0, 1)],
        "a rule that stops short of the band must not split it into separate column groups, got {groups:?}"
    );
}

#[test]
fn test_is_regular_lattice() {
    // Regular ~20pt pitch with one wider row-label gap on the left. ~keep
    let regular: Vec<ColumnCluster> = [113.0, 150.0, 170.0, 190.0, 210.0, 230.0]
        .iter()
        .map(|&x| col_at(x))
        .collect();
    assert!(is_regular_lattice(&regular));

    let small: Vec<ColumnCluster> = [100.0, 200.0, 300.0].iter().map(|&x| col_at(x)).collect();
    assert!(!is_regular_lattice(&small));

    // Irregular gaps (prose that happened to align) → rejected. ~keep
    let irregular: Vec<ColumnCluster> = [100.0, 140.0, 320.0, 330.0, 500.0, 505.0]
        .iter()
        .map(|&x| col_at(x))
        .collect();
    assert!(!is_regular_lattice(&irregular));
}

#[test]
fn test_is_data_value() {
    for v in ["5,012", "+2%", "240", "-1.5", "1,000.50", "67", "\u{2212}3"] {
        assert!(is_data_value(v), "{v:?} should be a data value");
    }
    for w in ["FY22", "Mercury", "Body", "", "YoY", "$", "+", "Q1"] {
        assert!(!is_data_value(w), "{w:?} should NOT be a data value");
    }
}

#[test]
fn test_quality_gate_admits_numeric_table_rejects_prose_split() {
    let row = |cells: &[&str]| TableRow {
        cells: cells.iter().map(|c| prose_cell(c)).collect(),
        is_header: false,
    };
    // A dense numeric metrics table: ~all single-token numeric cells. Must
    // PASS (the prose ratio excludes data values). ~keep
    let mut numeric = Table::new();
    numeric.col_count = 8;
    for r in [
        ["Body", "FY22", "FY23", "FY24", "FY25", "YoY", "Plan", "Var"],
        [
            "Mercury Transits",
            "5,012",
            "5,210",
            "5,488",
            "5,612",
            "+2%",
            "5,600",
            "+12",
        ],
        [
            "Venus Phases",
            "1,840",
            "1,902",
            "1,975",
            "2,041",
            "+3%",
            "2,030",
            "+11",
        ],
    ] {
        numeric.rows.push(row(&r));
    }
    assert!(
        passes_spatial_quality_gate(&numeric),
        "dense numeric table must pass the spatial quality gate"
    );

    // Prose accidentally split into single-word columns must still be REJECTED. ~keep
    let mut prose = Table::new();
    prose.col_count = 6;
    for _ in 0..3 {
        prose.rows.push(row(&["the", "quick", "brown", "fox", "jumps", "over"]));
    }
    assert!(
        !passes_spatial_quality_gate(&prose),
        "word-dominated single-word split must still be rejected"
    );
}

#[test]
fn spatial_cjk_prose_detection_includes_hangul_syllables() {
    let mut table = Table::new();
    table.col_count = 2;
    table.rows.push(TableRow {
        cells: vec![prose_cell("한국어"), prose_cell("한국어문장은표로분류되면안된다")],
        is_header: false,
    });

    assert!(looks_like_cjk_prose(&table));
}

#[test]
fn test_looks_like_cjk_prose() {
    let row = |cells: &[&str]| TableRow {
        cells: cells.iter().map(|c| prose_cell(c)).collect(),
        is_header: false,
    };
    // CJK prose mis-split into columns: a long ideograph/kana run in a cell. ~keep
    let mut prose = Table::new();
    prose.col_count = 2;
    prose.rows.push(row(&[
        "\u{30CD}\u{30B3}",
        "\u{72ED}\u{7FA9}\u{306B}\u{306F}\u{98DF}\u{8089}\u{76EE}\u{30CD}\u{30B3}\u{79D1}\u{30CD}\u{30B3}\u{5C5E}",
    ]));
    assert!(looks_like_cjk_prose(&prose));

    // A genuine CJK data table — short label + number cells — is NOT prose. ~keep
    let mut table = Table::new();
    table.col_count = 2;
    table.rows.push(row(&["\u{58F2}\u{4E0A}", "1,234"]));
    table.rows.push(row(&["\u{5229}\u{76CA}", "567"]));
    assert!(!looks_like_cjk_prose(&table));

    // Latin prose has no long CJK run. ~keep
    let mut latin = Table::new();
    latin.col_count = 2;
    latin.rows.push(row(&["Region", "North"]));
    assert!(!looks_like_cjk_prose(&latin));
}

#[test]
fn test_looks_like_bulleted_list_rejects_bullet_cells() {
    let row = |cells: &[&str]| TableRow {
        cells: cells.iter().map(|c| prose_cell(c)).collect(),
        is_header: false,
    };
    // A bulleted list mis-fused into two columns: lone bullet markers in
    // the first column → recognise as a list, not a table. ~keep
    let mut list = Table::new();
    list.col_count = 2;
    list.rows.push(row(&["\u{2022}", "Ship the API."]));
    list.rows.push(row(&["\u{2022}", "Write the docs."]));
    assert!(looks_like_bulleted_list(&list));

    // A genuine two-column data table has no lone-bullet cell. ~keep
    let mut table = Table::new();
    table.col_count = 2;
    table.rows.push(row(&["Region", "Q1"]));
    table.rows.push(row(&["North", "120"]));
    assert!(!looks_like_bulleted_list(&table));

    // A cell that merely *starts* with a dash but carries text (a value or
    // a negative number) is not a bullet marker. ~keep
    let mut dash = Table::new();
    dash.col_count = 2;
    dash.rows.push(row(&["Delta", "-12"]));
    assert!(!looks_like_bulleted_list(&dash));
}

/// Prose gate: a wrapped paragraph mis-split into a table — a row
/// crossing a sentence boundary ("...to 23,500. Stockout rate...") must
/// be recognised as prose and rejected.
#[test]
fn test_looks_like_prose_paragraph_detects_sentence_crossing_row() {
    let mut t = Table::new();
    t.col_count = 4;
    t.rows.push(TableRow {
        cells: vec![
            prose_cell("Total SKU count grew 15%"),
            prose_cell("quarter-over-quarter to"),
            prose_cell("23,500."),
            prose_cell("Stockout rate improved by 200 basis"),
        ],
        is_header: false,
    });
    assert!(looks_like_prose_paragraph(&t));
}

/// Caseless scripts (Bengali here) have no capital-letter signal at all,
/// so their sentence-final danda ('।') must be treated as a terminator
/// in its own right. Real-world PDFs sometimes render the danda with a
/// stray gap before it ("প্রাণী ।"), so the check must tolerate that.
#[test]
fn test_looks_like_prose_paragraph_detects_bengali_danda_crossing_row() {
    let mut t = Table::new();
    t.col_count = 4;
    t.rows.push(TableRow {
        cells: vec![
            prose_cell("বিড়াল একটি গার্হস্থ্য প্রজাতি"),
            prose_cell("স্তন্যপায়ী প্রাণী"),
            prose_cell("। এটি"),
            prose_cell("ফেলিডা পরিবারের একমাত্র গৃহপালিত প্রজাতি"),
        ],
        is_header: false,
    });
    assert!(looks_like_prose_paragraph(&t));
}

/// REGRESSION GUARD: a genuine data table (short value/label cells, no
/// sentence crossing a row) must NOT be flagged as prose.
#[test]
fn test_looks_like_prose_paragraph_keeps_real_table() {
    let mut t = Table::new();
    t.col_count = 4;
    for cells in [
        ["Zone", "Pallets stored", "11,100", "-2.5%"],
        ["A", "Utilization", "87%", "-3pp"],
        ["B", "Damage rate", "0.3%", "-0.2pp"],
    ] {
        t.rows.push(TableRow {
            cells: cells.iter().map(|c| prose_cell(c)).collect(),
            is_header: false,
        });
    }
    assert!(!looks_like_prose_paragraph(&t));
}

#[test]
fn test_line_clustering_multiple_tables() {
    let lines = vec![
        make_rect_path(10.0, 100.0, 50.0, 20.0),
        make_rect_path(10.0, 50.0, 50.0, 20.0), // Far away vertically ~keep
    ];
    let config = TableDetectionConfig::default();
    let clusters = group_lines_into_clusters(&lines, &config);
    assert_eq!(
        clusters.len(),
        2,
        "Should find 2 separate table regions with optimized clustering"
    );
}

/// A box drawn as one closed cell: two dividers rise from its lower rule and stop inside it, above a 2-row grid
/// whose columns line up with the dividers. The box holds a title and a row of labels. ~keep
fn closed_box_grid(dividers: bool) -> (Vec<TextSpan>, Vec<crate::elements::PathContent>) {
    let mut paths = vec![make_rect_path(170., 180., 190., 40.)];
    if dividers {
        paths.extend([make_v_line(250., 180., 20.), make_v_line(320., 180., 20.)]);
    }
    paths.extend([100., 140., 180.].map(|y| make_h_line(100., y, 260.)));
    paths.extend([100., 170., 250., 320., 360.].map(|x| make_v_line(x, 100., 80.)));
    let spans = vec![
        create_test_span("Predicted", 220., 204., 40., 10.),
        create_test_span("class", 265., 204., 30., 10.),
        create_test_span("Neg", 195., 184., 20., 10.),
        create_test_span("Pos", 275., 184., 20., 10.),
        create_test_span("Total", 335., 184., 20., 10.),
        create_test_span("Alpha", 104., 154., 40., 10.),
        create_test_span("10", 200., 154., 10., 10.),
        create_test_span("3", 280., 154., 10., 10.),
        create_test_span("13", 335., 154., 10., 10.),
        create_test_span("Beta", 104., 114., 40., 10.),
        create_test_span("4", 200., 114., 10., 10.),
        create_test_span("8", 280., 114., 10., 10.),
        create_test_span("12", 335., 114., 10., 10.),
    ];
    (spans, paths)
}

fn cell_words(table: &Table) -> Vec<String> {
    let mut words: Vec<String> = table
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .flat_map(|cell| cell.text.split_whitespace().map(str::to_owned))
        .collect();
    words.sort();
    words
}

#[test]
fn a_box_whose_dividers_stop_inside_it_is_one_flagged_cell_with_one_label_band() {
    let (spans, paths) = closed_box_grid(true);
    let tables = detect_tables_with_lines(&spans, &paths, &TableDetectionConfig::strict());
    let [table] = tables.as_slice() else {
        panic!("one table expected, got {}", tables.len());
    };
    assert!(table.closed_box, "the box formed a closed-box cell");
    let mut expected: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
    expected.sort();
    assert_eq!(
        cell_words(table),
        expected,
        "every printed word stays in exactly one cell"
    );
    let band = table
        .rows
        .iter()
        .find(|row| row.cells.iter().any(|cell| cell.text.contains("Predicted")))
        .expect("the label band is a row");
    assert!(band.is_header, "the label band is a header row");
    assert!(
        band.cells
            .iter()
            .any(|cell| cell.text.contains("Predicted") && cell.text.contains("Total") && cell.is_header),
        "the title and the label row stay in one header cell: {:?}",
        band.cells.iter().map(|cell| &cell.text).collect::<Vec<_>>()
    );
}

#[test]
fn a_box_with_no_dividers_inside_it_is_not_flagged() {
    let (spans, paths) = closed_box_grid(false);
    let tables = detect_tables_with_lines(&spans, &paths, &TableDetectionConfig::strict());
    assert!(!tables.is_empty(), "the grid is still found");
    assert!(tables.iter().all(|table| !table.closed_box));
}

/// One ruled row: a closed box between plain cells, each cell with two lines of text. ~keep
fn closed_box_label_band() -> (Vec<TextSpan>, Vec<crate::elements::PathContent>) {
    let mut paths = vec![make_rect_path(170., 180., 190., 40.)];
    paths.extend([make_v_line(250., 180., 20.), make_v_line(320., 180., 20.)]);
    paths.extend([180., 220.].map(|y| make_h_line(100., y, 540.)));
    paths.extend([100., 170., 360., 430., 500., 570., 640.].map(|x| make_v_line(x, 180., 40.)));
    let mut spans = Vec::new();
    for (x, name) in [(110., "A"), (370., "B"), (440., "C"), (510., "D"), (580., "E")] {
        spans.push(create_test_span(&format!("{name}1"), x, 204., 20., 10.));
        spans.push(create_test_span(&format!("{name}2"), x, 184., 20., 10.));
    }
    spans.push(create_test_span("Top", 220., 204., 30., 10.));
    spans.push(create_test_span("Low", 220., 184., 30., 10.));
    (spans, paths)
}

/// The label band of a closed box with no body rows under it stays one header row. A one-row grid is not a
/// table: without the header mark the text-position split cuts the band into two rows and a table appears. ~keep
#[test]
fn a_closed_box_label_band_with_no_body_rows_is_not_a_table() {
    let (spans, paths) = closed_box_label_band();
    let tables = detect_tables_with_lines(&spans, &paths, &TableDetectionConfig::strict());
    assert!(
        tables.iter().all(|table| !table.is_real_grid()),
        "no real grid expected, got {:?}",
        tables
            .iter()
            .map(|table| table.rows.iter().map(|row| row.cells.len()).collect::<Vec<_>>())
            .collect::<Vec<_>>()
    );
}

fn band_row(x: f32, y: f32, width: f32, height: f32) -> TableRow {
    let cell = TableCell {
        text: "Band".to_string(),
        spans: Vec::new(),
        colspan: 1,
        rowspan: 1,
        mcids: Vec::new(),
        bbox: Some(Rect::new(x, y, width, height)),
        is_header: false,
    };
    TableRow {
        cells: vec![cell],
        is_header: false,
    }
}

fn boxed_cell() -> IntersectionCell {
    IntersectionCell {
        x1: 0.,
        y1: 0.,
        x2: 100.,
        y2: 20.,
        closed_box: true,
    }
}

#[test]
fn a_row_of_the_exact_size_of_a_closed_box_cell_is_its_label_band() {
    let mut rows = [band_row(0., 0., 100., 20.)];
    mark_closed_box_label_rows(&mut rows, &[boxed_cell()]);
    assert!(rows[0].is_header && rows[0].cells[0].is_header);
}

#[test]
fn a_row_that_misses_one_edge_of_a_closed_box_cell_is_not_its_label_band() {
    let rows = [
        ("left edge", band_row(10., 0., 90., 20.)),
        ("right edge", band_row(0., 0., 90., 20.)),
        ("top edge", band_row(0., 0., 100., 30.)),
        ("bottom edge", band_row(0., -10., 100., 30.)),
    ];
    for (edge, row) in rows {
        let mut rows = [row];
        mark_closed_box_label_rows(&mut rows, &[boxed_cell()]);
        assert!(!rows[0].is_header && !rows[0].cells[0].is_header, "{edge}");
    }
}

#[test]
fn a_title_row_above_a_closed_box_band_is_a_header_row() {
    let mut rows = [
        band_row(0., 20., 100., 10.),
        band_row(0., 0., 100., 20.),
        band_row(0., -20., 100., 20.),
    ];
    mark_closed_box_label_rows(&mut rows, &[boxed_cell()]);
    let headers: Vec<bool> = rows.iter().map(|row| row.is_header && row.cells[0].is_header).collect();
    assert_eq!(headers, [true, true, false]);
}

#[test]
fn a_body_row_above_a_closed_box_band_stays_a_body_row_when_it_reaches_into_the_box() {
    let mut rows = [band_row(0., 10., 100., 30.), band_row(0., 0., 100., 20.)];
    mark_closed_box_label_rows(&mut rows, &[boxed_cell()]);
    let headers: Vec<bool> = rows.iter().map(|row| row.is_header).collect();
    assert_eq!(headers, [false, true]);
}

fn table_at(x: f32, y: f32, width: f32, height: f32) -> Table {
    let mut table = Table::new();
    table.bbox = Some(Rect::new(x, y, width, height));
    table
}

fn flagged_by(table: Table, group_box: [f32; 4]) -> bool {
    mark_closed_box_tables(vec![table], &[group_box])[0].closed_box
}

#[test]
fn a_table_sharing_half_of_its_smaller_area_with_a_closed_box_group_is_flagged() {
    assert!(
        flagged_by(table_at(0., 0., 10., 10.), [4., 0., 14., 10.]),
        "just over half"
    );
    assert!(
        flagged_by(table_at(10., 10., 10., 10.), [0., 0., 100., 100.]),
        "a small table inside a large box"
    );
    assert!(
        flagged_by(table_at(0., 0., 100., 100.), [10., 10., 20., 20.]),
        "a large table around a small box"
    );
}

#[test]
fn a_table_sharing_less_than_half_of_its_smaller_area_with_a_closed_box_group_is_not_flagged() {
    assert!(!flagged_by(table_at(0., 0., 10., 10.), [8., 0., 18., 10.]), "a fifth");
    assert!(
        !flagged_by(table_at(0., 0., 10., 10.), [20., 20., 30., 30.]),
        "apart on both axes, where both extents are negative"
    );
}

#[test]
fn a_header_cell_with_no_body_cell_under_it_keeps_the_top_of_the_body_as_its_floor() {
    let cell = |x1: f32, y1: f32, x2: f32, y2: f32, closed_box: bool| IntersectionCell {
        x1,
        y1,
        x2,
        y2,
        closed_box,
    };
    let cells = [
        cell(0., 0., 40., 20., true),
        cell(40., 0., 80., 20., false),
        cell(40., 20., 80., 60., false),
        cell(0., 20., 38., 40., false),
        cell(38., 20., 40., 40., false),
    ];
    let joined = attach_spanning_headers(&cells, vec![vec![0, 1, 2], vec![3]], 3);
    assert_eq!(joined.len(), 1, "a header over the box cell joins the body: {joined:?}");
    let apart = attach_spanning_headers(&cells, vec![vec![0, 1, 2], vec![3, 4]], 3);
    assert_eq!(
        apart.len(),
        2,
        "a sliver with no body cell under it keeps the group out: {apart:?}"
    );
}

/// The header overlaps a body cell with a top at 20 and one with a top at 60. It must clear the taller one. ~keep
#[test]
fn a_header_over_body_cells_of_different_heights_clears_the_tallest_of_them() {
    let cell = |x1: f32, y1: f32, x2: f32, y2: f32, closed_box: bool| IntersectionCell {
        x1,
        y1,
        x2,
        y2,
        closed_box,
    };
    let body = [
        cell(0., 0., 40., 20., true),
        cell(40., 0., 80., 20., false),
        cell(40., 20., 80., 60., false),
    ];
    let over_the_low_cell = cell(0., 20., 40., 40., false);
    let mut cells = body.to_vec();
    cells.push(over_the_low_cell);
    let joined = attach_spanning_headers(&cells, vec![vec![0, 1, 2], vec![3]], 3);
    assert_eq!(
        joined.len(),
        1,
        "control: a header over the low cell alone joins: {joined:?}"
    );
    let over_both = cell(20., 20., 60., 40., false);
    let mut cells = body.to_vec();
    cells.push(over_both);
    let apart = attach_spanning_headers(&cells, vec![vec![0, 1, 2], vec![3]], 3);
    assert_eq!(
        apart.len(),
        2,
        "a header that overlaps a cell with a top at 60 stays out: {apart:?}"
    );
}

fn plain_cell(x1: f32, y1: f32, x2: f32, y2: f32) -> IntersectionCell {
    IntersectionCell {
        x1,
        y1,
        x2,
        y2,
        closed_box: false,
    }
}

/// Each edge of the box comes from a different cell, so a swapped minimum or maximum on any edge moves the box. ~keep
#[test]
fn the_box_of_a_group_reaches_the_outer_edge_of_every_side_from_a_different_cell() {
    let cells = [
        plain_cell(0., 10., 50., 20.),
        plain_cell(30., 0., 100., 15.),
        plain_cell(10., 5., 60., 40.),
    ];
    assert_eq!(group_box(&cells), [0., 0., 100., 40.]);
}

#[test]
fn a_table_over_the_far_side_of_a_multi_cell_group_is_flagged_by_the_box_of_that_group() {
    let cells = [
        plain_cell(0., 10., 50., 20.),
        plain_cell(30., 0., 100., 15.),
        plain_cell(10., 5., 60., 40.),
    ];
    let group = group_box(&cells);
    assert!(
        flagged_by(table_at(60., 25., 30., 30.), group),
        "a table over the right and top of the group"
    );
    assert!(
        flagged_by(table_at(0., 0., 30., 30.), group),
        "a table over the left and bottom of the group"
    );
}

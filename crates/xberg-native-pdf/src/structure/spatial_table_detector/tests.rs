use super::*;
use crate::geometry::Rect;
use crate::layout::text_block::{Color, FontWeight};

fn ruled_grid_config() -> TableDetectionConfig {
    TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        column_tolerance: 3.0,
        row_tolerance: 2.0,
        regular_row_ratio: 0.5,
        column_merge_threshold: 12.0,
        v_split_gap: 4.0,
        text_fallback: false,
        ..TableDetectionConfig::default()
    }
}

/// 2026-14578 table 2: rules run across the whole table, column rules only between columns.
fn interior_ruled_table(drawn_frame: bool) -> Vec<crate::elements::PathContent> {
    use crate::elements::PathContent;
    let mut lines = vec![
        PathContent::line(45., 400., 567., 400.),
        PathContent::line(45., 380., 567., 380.),
        PathContent::line(45., 300., 567., 300.),
    ];
    let columns: &[f32] = if drawn_frame {
        &[45., 389., 464., 500., 535., 567.]
    } else {
        &[389., 464., 500., 535.]
    };
    lines.extend(columns.iter().map(|&x| PathContent::line(x, 300., x, 400.)));
    lines
}

fn interior_ruled_table_text(with_outer_columns: bool) -> Vec<TextSpan> {
    let mut spans = vec![
        create_test_span("669", 420., 355., 15., 9.),
        create_test_span("0.04", 470., 355., 18., 9.),
        create_test_span("0.4", 505., 355., 12., 9.),
    ];
    if with_outer_columns {
        spans.extend([
            create_test_span("Stock", 150., 385., 25., 9.),
            create_test_span("Laguna Madre ........", 50., 355., 300., 9.),
            create_test_span("PBR", 545., 385., 18., 9.),
            create_test_span("2", 555., 355., 5., 9.),
        ]);
    }
    spans
}

fn single_divider_table() -> Vec<crate::elements::PathContent> {
    use crate::elements::PathContent;
    vec![
        PathContent::line(45., 400., 567., 400.),
        PathContent::line(45., 380., 567., 380.),
        PathContent::line(45., 300., 567., 300.),
        PathContent::line(306., 300., 306., 400.),
    ]
}

fn open_edges(lines: &[crate::elements::PathContent], spans: &[TextSpan]) -> Vec<Edge> {
    let (mut h_edges, mut v_edges) = extract_edges(lines);
    snap_and_merge(&mut h_edges);
    snap_and_merge(&mut v_edges);
    open_outer_column_edges(&h_edges, &v_edges, spans)
}

fn col_at(x: f32) -> ColumnCluster {
    ColumnCluster {
        x_center: x,
        x_min: x - 3.0,
        x_max: x + 3.0,
        span_indices: Vec::new(),
    }
}

fn prose_cell(text: &str) -> TableCell {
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

/// GH#1656 (the reporter's "observed alongside"): the carrier's drawing style, Word's way
/// of drawing cell borders -- every rule cut at the crossings into per-cell 0.48pt filled
/// bars with 0.48pt corner squares between them. The reporter's page-28 coordinates:
/// 13 H rules at an 11.40pt pitch from y 472.46, V rules at x 45.12 / 151.50 / 321.60. ~keep
fn gh1656_segmented_rule_table() -> (Vec<TextSpan>, Vec<crate::elements::PathContent>) {
    const BAR: f32 = 0.48;
    const PITCH: f32 = 11.40;
    const Y0: f32 = 472.46;
    const ROWS: usize = 12;
    let col_xs = [45.12_f32, 151.50, 321.60];
    let mut paths = Vec::new();
    for r in 0..=ROWS {
        let y = Y0 + r as f32 * PITCH;
        for pair in col_xs.windows(2) {
            paths.push(make_rect_path(pair[0] + BAR, y, pair[1] - pair[0] - BAR, BAR));
        }
        for &x in &col_xs {
            paths.push(make_rect_path(x, y, BAR, BAR));
        }
        if r < ROWS {
            for &x in &col_xs {
                paths.push(make_rect_path(x, y + BAR, BAR, PITCH - BAR));
            }
        }
    }
    let mut spans = Vec::new();
    for r in 0..ROWS {
        let y = Y0 + (ROWS - 1 - r) as f32 * PITCH + 2.0;
        spans.push(create_test_span(&format!("{}", r + 1), 50.0, y, 10.0, 8.0));
        spans.push(create_test_span(&format!("{}", 130 + r * 15), 160.0, y, 20.0, 8.0));
    }
    (spans, paths)
}

fn source_header_probe(
    labels: [&str; 3],
    bold_rows: &[usize],
    shaded_rows: &[usize],
    unshaded_header_column: Option<usize>,
    overpaint_height: f32,
) -> Vec<Table> {
    use crate::elements::PathContent;
    let mut paths = Vec::new();
    for row in 0..=3 {
        paths.push(PathContent::line(0., row as f32 * 20., 240., row as f32 * 20.));
    }
    for column in 0..=3 {
        paths.push(PathContent::line(column as f32 * 80., 0., column as f32 * 80., 60.));
    }
    let mut spans = Vec::new();
    for row in 0..3 {
        for column in 0..3 {
            let text = if row == 0 {
                labels[column]
            } else {
                ["alpha", "beta", "gamma"][column]
            };
            let mut span = create_test_span(text, column as f32 * 80. + 5., 45. - row as f32 * 20., 40., 10.);
            if bold_rows.contains(&row) {
                span.font_weight = FontWeight::Bold;
            }
            spans.push(span);
            if shaded_rows.contains(&row) && !(row == 0 && unshaded_header_column == Some(column)) {
                let mut fill = PathContent::rect(column as f32 * 80., 40. - row as f32 * 20., 80., 20.);
                fill.stroke_color = None;
                fill.fill_color = Some(Color::new(0.85, 0.85, 0.85));
                paths.push(fill);
            }
        }
    }
    if overpaint_height > 0.0 {
        let mut cover = PathContent::rect(0., 40., 240., overpaint_height);
        cover.stroke_color = None;
        cover.fill_color = Some(Color::new(1., 1., 1.));
        paths.push(cover);
    }
    let tables = detect_tables_with_lines(&spans, &paths, &TableDetectionConfig::strict());
    assert_eq!(tables.len(), 1, "actual ruled detector must execute: {tables:?}");
    assert_eq!((tables[0].rows.len(), tables[0].col_count), (3, 3));
    tables
}

fn nested_fill_source() -> (
    Vec<crate::elements::PathContent>,
    crate::elements::PathContent,
    crate::elements::PathContent,
) {
    use crate::elements::PathContent;
    let rules = vec![
        PathContent::line(0., 0., 80., 0.),
        PathContent::line(0., 40., 80., 40.),
        PathContent::line(0., 0., 0., 40.),
        PathContent::line(80., 0., 80., 40.),
    ];
    let mut outer = PathContent::rect(0., 0., 80., 40.);
    outer.stroke_color = None;
    outer.fill_color = Some(Color::black());
    let mut inner = PathContent::rect(4., 10., 72., 20.);
    inner.stroke_color = None;
    inner.fill_color = Some(Color::black());
    (rules, outer, inner)
}

fn aligned_multilabel_source() -> (Vec<TextSpan>, Vec<crate::elements::PathContent>) {
    use crate::elements::PathContent;
    let mut paths = vec![
        PathContent::line(0., 0., 240., 0.),
        PathContent::line(0., 80., 240., 80.),
        PathContent::line(0., 0., 0., 80.),
        PathContent::line(240., 0., 240., 80.),
    ];
    for x in [80., 160.] {
        paths.push(PathContent::line(x, 0., x, 80.));
    }
    for y in [20., 40., 60.] {
        paths.push(PathContent::line(80., y, 240., y));
    }
    let mut spans = Vec::new();
    for row in 0..4 {
        for column in 0..3 {
            let text = if column == 0 {
                format!("Label{row}")
            } else {
                format!("Value{row}col{column}")
            };
            spans.push(create_test_span(
                &text,
                column as f32 * 80. + 5.,
                65. - row as f32 * 20.,
                50.,
                10.,
            ));
        }
    }
    (spans, paths)
}

fn two_header_band_source(multilabel: bool) -> (Vec<TextSpan>, Vec<crate::elements::PathContent>) {
    use crate::elements::PathContent;
    let (mut spans, mut paths) = aligned_multilabel_source();
    paths.extend([
        PathContent::line(0., 20., 80., 20.),
        PathContent::line(0., 40., 80., 40.),
    ]);
    for span in &mut spans {
        if span.bbox.y > 40. {
            span.font_weight = FontWeight::Bold;
        }
    }
    let mut shading = PathContent::rect(0., 40., 240., 40.);
    shading.stroke_color = None;
    shading.fill_color = Some(Color::new(0.85, 0.85, 0.85));
    paths.push(shading);
    if !multilabel {
        spans.remove(0);
        spans[2].text = "Requirements".into();
    }
    (spans, paths)
}

fn header_band_tables(spans: &[TextSpan], paths: &[crate::elements::PathContent]) -> Vec<Table> {
    let tables = detect_tables_with_lines(spans, paths, &TableDetectionConfig::strict());
    assert!(!tables.is_empty(), "actual geometry route must produce tables");
    for row in 0..4 {
        for column in [1, 2] {
            let expected = format!("Value{row}col{column}");
            assert_eq!(
                tables
                    .iter()
                    .flat_map(|table| &table.rows)
                    .flat_map(|row| &row.cells)
                    .filter(|cell| cell.text == expected)
                    .count(),
                1,
                "{expected}"
            );
        }
    }
    tables
}

struct MergeSourceFixture {
    spans: Vec<TextSpan>,
    grid: GridStructure,
    merges: Vec<Vec<CellMergeInfo>>,
}

fn merge_source_fixture() -> MergeSourceFixture {
    let spans: Vec<_> = (0..2)
        .flat_map(|row| {
            (0..3).map(move |column| {
                create_test_span(
                    &format!("Cell{row}{column}"),
                    column as f32 * 80.,
                    60. - row as f32 * 20.,
                    50.,
                    10.,
                )
            })
        })
        .collect();
    let columns = detect_columns(&spans, 3., 12.);
    let rows = detect_rows(&spans, 2.);
    let grid = assign_spans_to_cells(&spans, &columns, &rows);
    assert_eq!((grid.cells.len(), grid.cells[0].len()), (2, 3));
    let merges = vec![
        vec![
            CellMergeInfo {
                colspan: 1,
                rowspan: 1,
                covered: false
            };
            3
        ];
        2
    ];
    MergeSourceFixture { spans, grid, merges }
}

fn assert_merge_source_once(table: &Table, source: &[TextSpan]) {
    let mut actual: Vec<_> = table
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .flat_map(|cell| &cell.spans)
        .map(|span| serde_json::to_string(span).unwrap())
        .collect();
    let mut expected: Vec<_> = source.iter().map(|span| serde_json::to_string(span).unwrap()).collect();
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected);
}

pub(super) fn create_test_span(text: &str, x: f32, y: f32, width: f32, height: f32) -> TextSpan {
    TextSpan {
        provenance: None,
        text_rise: 0.0,
        artifact_type: None,
        text: text.to_string(),
        bbox: Rect::new(x, y, width, height),
        font_name: "TestFont".into(),
        font_size: 12.0,
        font_weight: FontWeight::Normal,
        is_italic: false,
        is_monospace: false,
        color: Color::black(),
        mcid: None,
        mcid_scope: None,
        sequence: 0,
        split_boundary_before: false,
        offset_semantic: false,
        char_spacing: 0.0,
        word_spacing: 0.0,
        horizontal_scaling: 1.0,
        primary_detected: false,
        char_widths: vec![],
        glyph_geometry: None,
        char_x_offsets: Vec::new(),
        heading_level: None,
        rotation_degrees: 0.0,
        wmode: 0,
        rtl_draw_logical: false,
        ligature_glyph: false,
        sheared: false,
        mirrored: false,
        page_rotation_applied: 0,
        ink_extent: None,
        style: None,
        inferred_space_offsets: Vec::new(),
    }
}
fn make_h_line(x: f32, y: f32, width: f32) -> crate::elements::PathContent {
    crate::elements::PathContent::line(x, y, x + width, y)
}
fn make_v_line(x: f32, y: f32, height: f32) -> crate::elements::PathContent {
    crate::elements::PathContent::line(x, y, x, y + height)
}
fn make_line_path(x1: f32, y1: f32, x2: f32, y2: f32) -> crate::elements::PathContent {
    crate::elements::PathContent::line(x1, y1, x2, y2)
}
fn make_rect_path(x: f32, y: f32, w: f32, h: f32) -> crate::elements::PathContent {
    crate::elements::PathContent::rect(x, y, w, h)
}

/// Two ruled grids side by side (x 0..40 and 240..280) on two shared row bands (y 0..20,
/// 20..40), separated by a 200pt gutter no H rule crosses.
fn gutter_fixture() -> (Vec<Intersection>, Vec<Edge>, Vec<Edge>) {
    let edge = |coord, start, end| Edge { coord, start, end };
    let mut pts = Vec::new();
    for y in [0.0, 20.0, 40.0] {
        for x in [0.0, 40.0, 240.0, 280.0] {
            pts.push(Intersection { x, y });
        }
    }
    let mut h_edges = Vec::new();
    for y in [0.0, 20.0, 40.0] {
        h_edges.push(edge(y, 0.0, 40.0));
        h_edges.push(edge(y, 240.0, 280.0));
    }
    let v_edges = [0.0, 40.0, 240.0, 280.0].map(|x| edge(x, 0.0, 40.0)).to_vec();
    (pts, h_edges, v_edges)
}

fn cell_boxes(cells: &[IntersectionCell]) -> Vec<(f32, f32, f32, f32)> {
    cells.iter().map(|c| (c.x1, c.y1, c.x2, c.y2)).collect()
}

const SPLIT_CELLS: [(f32, f32, f32, f32); 4] = [
    (0.0, 0.0, 40.0, 20.0),
    (240.0, 0.0, 280.0, 20.0),
    (0.0, 20.0, 40.0, 40.0),
    (240.0, 20.0, 280.0, 40.0),
];

const RIGHT_ALIGNED_DECIMAL_INK: [(f32, f32); 2] = [(28.0, 20.0); 2];
const CENTERED_LABEL_INK: [(f32, f32); 2] = [(15.0, 20.0), (28.0, 20.0)];

#[derive(Clone, Copy)]
enum HeaderPaint {
    Plain,
    Grouped,
    Shaded,
    ShadedGroup,
    BoldGroup,
}

fn ruled_record_header_roles(
    rows: &[[&str; 5]],
    emphasized_after: Option<usize>,
    paint: HeaderPaint,
    decimal_ink: [(f32, f32); 2],
    glyph_widths: bool,
    shared_decimal_anchor: Option<f32>,
) -> Vec<bool> {
    let grouped = matches!(
        paint,
        HeaderPaint::Grouped | HeaderPaint::ShadedGroup | HeaderPaint::BoldGroup
    );
    let height = rows.len() as f32 * 20.0;
    let mut lines: Vec<_> = (0..=rows.len())
        .map(|row| make_h_line(100.0, 500.0 + row as f32 * 20.0, 250.0))
        .collect();
    if let Some(row) = emphasized_after {
        lines[rows.len() - row - 1].stroke_width = 2.5;
    }
    lines.extend((0..=5).map(|column| {
        let rule_height = if grouped && column == 3 { height - 21.0 } else { height };
        make_v_line(100.0 + column as f32 * 50.0, 500.0, rule_height)
    }));
    if matches!(paint, HeaderPaint::Shaded | HeaderPaint::ShadedGroup) {
        let mut fill = make_rect_path(100.0, 500.0 + height - 40.0, 250.0, 40.0);
        fill.fill_color = Some(crate::layout::Color { r: 0.8, g: 0.8, b: 0.8 });
        fill.stroke_color = None;
        lines.insert(0, fill);
    }
    let spans: Vec<_> = rows
        .iter()
        .enumerate()
        .flat_map(|(row, values)| {
            values
                .iter()
                .enumerate()
                .filter(|(_, value)| !value.is_empty())
                .map(move |(column, value)| {
                    let (offset, width) = if value.contains('.') && is_data_value(value) {
                        decimal_ink[usize::from(row != 1)]
                    } else {
                        (5.0, 20.0)
                    };
                    let mut span = create_test_span(
                        value,
                        100.0 + column as f32 * 50.0 + offset,
                        500.0 + height - row as f32 * 20.0 - 15.0,
                        width,
                        10.0,
                    );
                    if matches!(paint, HeaderPaint::BoldGroup) && row <= 1 && column == 1 {
                        span.font_weight = crate::layout::FontWeight::Bold;
                        span.font_name = "Helvetica-Bold".into();
                    }
                    if glyph_widths && value.contains('.') && is_data_value(value) {
                        span.char_widths = vec![width / value.len() as f32; value.len()];
                        span.char_x_offsets = (0..value.len())
                            .map(|digit| span.bbox.x + digit as f32 * width / value.len() as f32)
                            .collect();
                        if let Some(anchor) = shared_decimal_anchor {
                            let dot = value.find('.').expect("fixture decimal point");
                            span.char_x_offsets[dot] = 100.0 + column as f32 * 50.0 + anchor;
                            span.char_widths[0] += if row == 1 { -2.0 } else { 4.0 };
                            span.char_widths[dot] += if row == 1 { 2.0 } else { -4.0 };
                        }
                    }
                    span
                })
        })
        .collect();
    let config = TableDetectionConfig::default();
    let clusters = group_lines_into_clusters(&lines, &config);
    let [cluster] = clusters.as_slice() else {
        panic!("expected one ruled grid");
    };
    let tables = detect_tables_in_cluster(&spans, &lines, cluster, &config);
    let [table] = tables.as_slice() else {
        panic!("expected one table");
    };
    assert_eq!(table.rows.len(), rows.len());
    if grouped {
        assert_eq!(table.rows[0].cells[2].colspan, 2);
    }
    table.rows.iter().map(|row| row.is_header).collect()
}

fn assert_grouped_rates_record_roles(decimal_ink: [(f32, f32); 2], glyph_widths: bool) {
    let rows = [
        ["Group", "Code", "Rates", "", "West"],
        ["Latency", "p50", "0.910", "0.850", "0.970"],
        ["Latency", "p95", "0.924", "0.863", "0.985"],
        ["Latency", "p99", "0.930", "0.888", "0.988"],
        ["Latency", "max", "0.937", "0.906", "1.001"],
    ];
    assert_eq!(
        ruled_record_header_roles(&rows, Some(1), HeaderPaint::Grouped, decimal_ink, glyph_widths, None),
        [true, false, false, false, false]
    );
}

// ========================================================================
// GH#1358: sideways table grid re-orientation
// ======================================================================== ~keep

/// Builds the ruled lines and text spans for a 2-physical-row x
/// 3-physical-column grid: 3 H-lines at y=0/20/40 (each spanning the full
/// x=0..90 width) crossed by 4 V-lines at x=0/30/60/90 (each spanning the
/// full y=0..40 height), with one span per cell whose text encodes its
/// *physical* (page-space) row/col as `"R{row}C{col}"` (row 0 = physical
/// top, i.e. the y=20..40 band; col 0 = physical left, i.e. x=0..30).
/// Every span gets `rotation_degrees` set to `rotation`.
fn rotated_grid_fixture(rotation: f32) -> (Vec<crate::elements::PathContent>, Vec<TextSpan>) {
    let lines = vec![
        make_h_line(0.0, 0.0, 90.0),
        make_h_line(0.0, 20.0, 90.0),
        make_h_line(0.0, 40.0, 90.0),
        make_v_line(0.0, 0.0, 40.0),
        make_v_line(30.0, 0.0, 40.0),
        make_v_line(60.0, 0.0, 40.0),
        make_v_line(90.0, 0.0, 40.0),
    ];
    // Column centres 15/45/75 (30pt-wide columns), row centres 30 (top
    // band y=20..40) / 10 (bottom band y=0..20); 10x10 spans centred on
    // each. ~keep
    let col_left_x = [10.0_f32, 40.0, 70.0];
    let row_bottom_y = [25.0_f32, 5.0]; // row 0 (top) then row 1 (bottom) ~keep
    let mut spans = Vec::new();
    for (row, &y) in row_bottom_y.iter().enumerate() {
        for (col, &x) in col_left_x.iter().enumerate() {
            let text = format!("R{row}C{col}");
            spans.push(TextSpan {
                rotation_degrees: rotation,
                ..create_test_span(&text, x, y, 10.0, 10.0)
            });
        }
    }
    (lines, spans)
}

fn rotated_grid_config() -> TableDetectionConfig {
    TableDetectionConfig {
        horizontal_strategy: TableStrategy::Lines,
        vertical_strategy: TableStrategy::Lines,
        min_table_cells: 2,
        min_table_columns: 2,
        ..TableDetectionConfig::default()
    }
}

// ========================================================================
// Borderless (text-clustering) counterpart of the GH#1358 sideways-table
// fix: `detect_tables_from_spans` has no ruling lines to define grid
// geometry, so its columns/rows come from `detect_columns`/`detect_rows`
// tolerance-clustering on physical page X/Y directly -- but the same
// "physical bucketing is right, axis labelling is wrong for a rotated
// table" defect applies, and is fixed the same way: a post-process
// reorientation of the finished `Table`. ~keep
// ======================================================================== ~keep

/// Same physical layout as `rotated_grid_fixture` (2 physical rows x 3
/// physical columns, one span per cell named by its *physical*
/// `"R{row}C{col}"` position) but with no ruling lines at all, so it
/// exercises the text-clustering path (`detect_tables_from_spans`)
/// instead of the intersection path. Every span gets `rotation_degrees`
/// set to `rotation`.
fn borderless_rotated_grid_fixture(rotation: f32) -> Vec<TextSpan> {
    let col_left_x = [10.0_f32, 40.0, 70.0];
    let row_bottom_y = [25.0_f32, 5.0]; // row 0 (top) then row 1 (bottom) ~keep
    let mut spans = Vec::new();
    for (row, &y) in row_bottom_y.iter().enumerate() {
        for (col, &x) in col_left_x.iter().enumerate() {
            let text = format!("R{row}C{col}");
            spans.push(TextSpan {
                rotation_degrees: rotation,
                ..create_test_span(&text, x, y, 10.0, 10.0)
            });
        }
    }
    spans
}

fn restart_grid(y: f32, values: [&str; 2]) -> Table {
    let rows = [
        ["", "", "Q/Q", "Q/Q %", "Y/Y"],
        ["", "1Q 2019", "Change", "Change", "Change"],
        ["Interest rate", values[0], "123", "12.2%", "10"],
        ["Gross fair value", values[1], "29", "1.7%", "47"],
    ];
    Table {
        rows: rows
            .into_iter()
            .map(|cells| TableRow {
                cells: cells
                    .into_iter()
                    .map(|text| TableCell {
                        text: text.into(),
                        spans: Vec::new(),
                        colspan: 1,
                        rowspan: 1,
                        mcids: Vec::new(),
                        bbox: None,
                        is_header: false,
                    })
                    .collect(),
                is_header: false,
            })
            .collect(),
        has_header: false,
        col_count: 5,
        bbox: Some(Rect::new(0.0, y, 300.0, 50.0)),
        closed_box: false,
    }
}

fn restart_rule(coord: f32) -> Edge {
    Edge {
        coord,
        start: 0.0,
        end: 300.0,
    }
}

type OutlinedGrid = (Table, [Edge; 2], [Edge; 2]);

fn outlined_grid(x: f32, y: f32, width: f32, rows: &[&[&str]]) -> OutlinedGrid {
    let height = 20.0 * rows.len() as f32;
    let table = Table {
        rows: rows
            .iter()
            .map(|cells| TableRow {
                cells: cells
                    .iter()
                    .map(|text| TableCell {
                        text: (*text).into(),
                        spans: Vec::new(),
                        colspan: 1,
                        rowspan: 1,
                        mcids: Vec::new(),
                        bbox: None,
                        is_header: false,
                    })
                    .collect(),
                is_header: false,
            })
            .collect(),
        has_header: false,
        col_count: rows[0].len(),
        bbox: Some(Rect::new(x, y, width, height)),
        closed_box: false,
    };
    let horizontal = [y, y + height].map(|coord| Edge {
        coord,
        start: x,
        end: x + width,
    });
    let vertical = [x, x + width].map(|coord| Edge {
        coord,
        start: y,
        end: y + height,
    });
    (table, horizontal, vertical)
}

fn merge_and_split_outlined(grids: &[&OutlinedGrid], connectors: &[Edge]) -> Vec<Vec<Vec<String>>> {
    let mut tables: Vec<_> = grids.iter().map(|(table, _, _)| table.clone()).collect();
    let horizontal: Vec<_> = grids.iter().flat_map(|(_, rules, _)| *rules).collect();
    let mut vertical: Vec<_> = grids.iter().flat_map(|(_, _, sides)| *sides).collect();
    vertical.extend_from_slice(connectors);
    snap_edges(&mut vertical);
    let (cuts, restart_members) = merge_vertically_adjacent_tables(&mut tables, &horizontal, &vertical);
    split_tables_at_section_dividers(
        tables,
        cuts,
        &restart_members,
        &horizontal,
        &vertical,
        &TableDetectionConfig::default(),
    )
    .iter()
    .map(|table| {
        table
            .rows
            .iter()
            .map(|row| row.cells.iter().map(|cell| cell.text.clone()).collect())
            .collect()
    })
    .collect()
}

fn grid_texts(grid: &OutlinedGrid) -> Vec<Vec<String>> {
    grid.0
        .rows
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.text.clone()).collect())
        .collect()
}

fn ruled_rows(rows: &[[&str; 3]], top: f32) -> Vec<TextSpan> {
    rows.iter()
        .enumerate()
        .flat_map(|(i, row)| {
            let y = top - 12.0 - i as f32 * 15.0;
            row.iter()
                .zip([60.0, 180.0, 280.0])
                .map(move |(text, x)| create_test_span(text, x, y, 40.0, 10.0))
        })
        .collect()
}

// -----------------------------------------------------------------
// validate_table_structure_internal: split-column-group tests
//
// These exercise has_split_modal_column_groups, the structural
// check that replaced the row-density gate. The detector rejects
// grids whose modal rows partition into two or more disconnected
// column-co-occurrence components. make_split_grid models the
// false-positive shape (two prose flows mis-clustered into one
// grid); make_grouped_grid models the sparse grouped-row-header
// shape from the scientific-table regression class; the real
// failure may also involve upstream column over-counting, while
// this unit fixture pins the validator-level property that sparse
// modal rows with connected populated columns are accepted.
// ----------------------------------------------------------------- ~keep

/// Build a minimal GridStructure with `num_rows` rows and
/// `num_cols` columns, where every row populates exactly
/// `populated_per_row` cells (the first N columns). Numeric
/// fields of `ColumnCluster` / `RowCluster` are arbitrary —
/// `validate_table_structure_internal` reads only
/// `grid.columns.len()` and the emptiness of each cell.
fn make_uniform_grid(num_cols: usize, num_rows: usize, populated_per_row: usize) -> GridStructure {
    let columns = (0..num_cols)
        .map(|_| ColumnCluster {
            x_center: 0.0,
            x_min: 0.0,
            x_max: 0.0,
            span_indices: vec![],
        })
        .collect();
    let rows = (0..num_rows)
        .map(|_| RowCluster {
            y_center: 0.0,
            y_min: 0.0,
            y_max: 0.0,
            span_indices: vec![],
        })
        .collect();
    let cells = (0..num_rows)
        .map(|_| {
            (0..num_cols)
                .map(|c| if c < populated_per_row { vec![0usize] } else { vec![] })
                .collect()
        })
        .collect();
    GridStructure { columns, rows, cells }
}

/// Build a GridStructure modelling two adjacent text flows
/// mis-clustered into one candidate grid. The first `num_cols / 2`
/// columns form the "left flow"; the remaining columns form the
/// "right flow". Rows alternate between populating only the left
/// flow and only the right flow. All rows have the same populated
/// cardinality (`num_cols / 2`), so the regular-row-ratio gate
/// passes at 1.00. `num_cols` must be even.
fn make_split_grid(num_cols: usize, num_rows: usize) -> GridStructure {
    assert!(num_cols.is_multiple_of(2), "make_split_grid requires even num_cols");
    let half = num_cols / 2;
    let columns = (0..num_cols)
        .map(|_| ColumnCluster {
            x_center: 0.0,
            x_min: 0.0,
            x_max: 0.0,
            span_indices: vec![],
        })
        .collect();
    let rows = (0..num_rows)
        .map(|_| RowCluster {
            y_center: 0.0,
            y_min: 0.0,
            y_max: 0.0,
            span_indices: vec![],
        })
        .collect();
    let cells = (0..num_rows)
        .map(|r| {
            let left_row = r % 2 == 0;
            (0..num_cols)
                .map(|c| {
                    let in_left_half = c < half;
                    if left_row == in_left_half { vec![0usize] } else { vec![] }
                })
                .collect()
        })
        .collect();
    GridStructure { columns, rows, cells }
}

/// Build a GridStructure modelling a hierarchical scientific table.
/// `total_cols` columns; the first `group_cols` are populated only
/// in the first row of each group of `group_size` consecutive rows;
/// the remaining columns are populated in every row. Models the
/// failure shape from arxiv_2510.24670v2: grouped row-headers above
/// dense data columns. The over-counting that the maintainer
/// described occurs upstream of this fixture; here we model the
/// post-clustering grid the validator actually sees. Numeric
/// cluster fields are arbitrary, matching the convention used by
/// `make_uniform_grid` and `make_split_grid`.
fn make_grouped_grid(total_cols: usize, num_rows: usize, group_cols: usize, group_size: usize) -> GridStructure {
    assert!(group_cols < total_cols, "group_cols must be < total_cols");
    assert!(group_size > 0, "group_size must be positive");
    let columns = (0..total_cols)
        .map(|_| ColumnCluster {
            x_center: 0.0,
            x_min: 0.0,
            x_max: 0.0,
            span_indices: vec![],
        })
        .collect();
    let rows = (0..num_rows)
        .map(|_| RowCluster {
            y_center: 0.0,
            y_min: 0.0,
            y_max: 0.0,
            span_indices: vec![],
        })
        .collect();
    let cells = (0..num_rows)
        .map(|r| {
            let is_group_header = r % group_size == 0;
            (0..total_cols)
                .map(|c| {
                    let populated = if c < group_cols { is_group_header } else { true };
                    if populated { vec![0usize] } else { vec![] }
                })
                .collect()
        })
        .collect();
    GridStructure { columns, rows, cells }
}

// ========================================================================
// consolidate_adjacent_table_fragments regression tests
// ======================================================================== ~keep

/// Build a minimal Table with a bbox and col_count for consolidation tests.
fn make_fragment(x: f32, y: f32, width: f32, height: f32, cols: u32) -> Table {
    let mut t = Table::new();
    t.bbox = Some(Rect::new(x, y, width, height));
    t.col_count = cols as usize;
    // Push one empty row so consolidation has something to extend; the
    // row count grows as fragments get merged. ~keep
    t.rows.push(TableRow::new(false));
    t
}

// ========================================================================
// cell_span_separator regression tests
// ======================================================================== ~keep

/// Helper to construct a TextSpan with just the fields the separator
/// rule actually reads: bbox, font_size, and text.
fn ts(text: &str, x: f32, y: f32, width: f32, fs: f32) -> TextSpan {
    TextSpan {
        provenance: None,
        text_rise: 0.0,
        artifact_type: None,
        text: text.to_string(),
        bbox: Rect::new(x, y, width, fs),
        font_size: fs,
        font_name: Default::default(),
        font_weight: crate::layout::text_block::FontWeight::Normal,
        color: Color::black(),
        mcid: None,
        mcid_scope: None,
        sequence: 0,
        split_boundary_before: false,
        offset_semantic: false,
        is_italic: false,
        is_monospace: false,
        char_spacing: 0.0,
        word_spacing: 0.0,
        horizontal_scaling: 100.0,
        primary_detected: false,
        char_widths: vec![],
        glyph_geometry: None,
        char_x_offsets: Vec::new(),
        heading_level: None,
        rotation_degrees: 0.0,
        wmode: 0,
        rtl_draw_logical: false,
        ligature_glyph: false,
        sheared: false,
        mirrored: false,
        page_rotation_applied: 0,
        ink_extent: None,
        style: None,
        inferred_space_offsets: Vec::new(),
    }
}

fn merged_split_row(widths: &[u32], active: &[bool]) -> (TableRow, Vec<Vec<Vec<usize>>>, Vec<TextSpan>) {
    let mut row = TableRow::new(false);
    let mut indices = Vec::new();
    let mut spans = Vec::new();
    let mut x = 0.0;
    for (ci, &width) in widths.iter().enumerate() {
        let mut cell = prose_cell("");
        cell.colspan = width;
        cell.bbox = Some(Rect::new(x, 170.0, width as f32 * 40.0, 50.0));
        let mut col_indices = Vec::new();
        if active[ci] {
            for (line, y) in [200.0, 180.0].into_iter().enumerate() {
                col_indices.push(spans.len());
                spans.push(create_test_span(&format!("C{ci}L{line}"), x + 5.0, y, 15.0, 0.0));
            }
        }
        x += width as f32 * 40.0;
        row.cells.push(cell);
        indices.push(col_indices);
    }
    (row, vec![indices], spans)
}

mod cell_text_and_row_splits;
mod rotation_and_merging;
mod ruled_cells;
mod rules_and_record_roles;
mod source_headers_and_strategies;

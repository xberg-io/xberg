use super::*;
use xberg_native_pdf::layout::TextSpan;
use xberg_native_pdf::structure::table_extractor::{Table as ExtractedTable, TableCell, TableRow};

fn merge_control_table(label: &str, page: u32, bounding_box: Option<BoundingBox>) -> NativeTable {
    let cells = (0..2).map(|row| vec![format!("{label}{row}"), String::new()]).collect();
    let grid_cells = (0..2)
        .map(|row| crate::types::GridCell {
            content: format!("{label}{row}"),
            row,
            col: 0,
            row_span: 1,
            col_span: 2,
            is_header: row == 0,
            bbox: None,
            heading_level: None,
            style_name: None,
        })
        .collect();
    NativeTable {
        scripts: None,
        source_members: None,
        cell_positions: None,
        complete_leading_header: false,
        closed_box: false,
        table: Table {
            cells,
            page_number: page,
            bounding_box,
            ..Default::default()
        },
        grid: Some(crate::types::TableGrid {
            rows: 2,
            cols: 2,
            cells: grid_cells,
        }),
    }
}

fn control_region() -> BoundingBox {
    BoundingBox {
        x0: 0.0,
        y0: 10.0,
        x1: 100.0,
        y1: 100.0,
    }
}

fn positioned_candidate(label: &str, rows: u32, cols: u32, bounds: BoundingBox) -> NativeTable {
    let mut entry = merge_control_table(label, 1, Some(bounds));
    entry.table.cells.clear();
    let mut grid = crate::types::TableGrid {
        rows,
        cols,
        cells: Vec::new(),
    };
    let width = (bounds.x1 - bounds.x0) / f64::from(cols);
    let height = (bounds.y1 - bounds.y0) / f64::from(rows);
    for row in 0..rows {
        let mut texts = Vec::new();
        let top = bounds.y1 - f64::from(row) * height;
        for col in 0..cols {
            let content = format!("{label} {row}:{col}");
            texts.push(content.clone());
            let left = bounds.x0 + f64::from(col) * width;
            grid.cells.push(crate::types::GridCell {
                content,
                row,
                col,
                row_span: 1,
                col_span: 1,
                is_header: row == 0,
                bbox: Some(BoundingBox {
                    x0: left,
                    y0: top - height,
                    x1: left + width,
                    y1: top,
                }),
                heading_level: None,
                style_name: None,
            });
        }
        entry.table.cells.push(texts);
    }
    entry.grid = Some(grid);
    assign_test_positions(&mut entry);
    entry
}

fn assign_test_positions(entry: &mut NativeTable) {
    entry.cell_positions = nested_candidates::cell_positions(&test_source_table(entry), &entry.table.cells);
}

fn test_source_table(entry: &NativeTable) -> ExtractedTable {
    let grid = entry.grid.as_ref().expect("positioned grid");
    ExtractedTable {
        rows: grid
            .cells
            .chunks(grid.cols as usize)
            .map(|row| TableRow {
                is_header: false,
                cells: row
                    .iter()
                    .map(|cell| {
                        let bbox = cell.bbox.map(|bbox| {
                            xberg_native_pdf::geometry::Rect::from_points(
                                bbox.x0 as f32,
                                bbox.y0 as f32,
                                bbox.x1 as f32,
                                bbox.y1 as f32,
                            )
                        });
                        TableCell {
                            text: cell.content.clone(),
                            spans: bbox
                                .map(|bbox| TextSpan {
                                    text: cell.content.clone(),
                                    bbox,
                                    ..Default::default()
                                })
                                .into_iter()
                                .collect(),
                            colspan: cell.col_span,
                            rowspan: cell.row_span,
                            mcids: Vec::new(),
                            bbox,
                            is_header: cell.is_header,
                        }
                    })
                    .collect(),
            })
            .collect(),
        col_count: grid.cols as usize,
        ..ExtractedTable::new()
    }
}

fn nested_candidates() -> (NativeTable, NativeTable) {
    let parent_bounds = BoundingBox {
        x0: 0.0,
        y0: 0.0,
        x1: 180.0,
        y1: 90.0,
    };
    let child = positioned_candidate(
        "detail",
        7,
        3,
        BoundingBox {
            x0: 20.0,
            y0: 20.0,
            x1: 80.0,
            ..parent_bounds
        },
    );
    let mut parent = positioned_candidate("summary", 9, 3, parent_bounds);
    parent.table.cells[2..].clone_from_slice(&child.table.cells);
    let parent_cells = &mut parent.grid.as_mut().expect("parent grid").cells;
    for (index, cell) in parent_cells[..6].iter_mut().enumerate() {
        let left = 90.0 + (index % 3) as f64 * 30.0;
        let top = 90.0 - (index / 3) as f64 * 10.0;
        cell.bbox = Some(BoundingBox {
            x0: left,
            y0: top - 10.0,
            x1: left + 30.0,
            y1: top,
        });
    }
    for (parent_cell, child_cell) in parent_cells[6..]
        .iter_mut()
        .zip(&child.grid.as_ref().expect("child grid").cells)
    {
        *parent_cell = child_cell.clone();
        parent_cell.row += 2;
        parent_cell.is_header = false;
    }
    assign_test_positions(&mut parent);
    (child, parent)
}

#[test]
fn should_drop_strict_candidate_repeated_in_a_larger_bordered_grid() {
    let (child, parent) = nested_candidates();
    let adjacent = positioned_candidate(
        "neighbor",
        5,
        2,
        BoundingBox {
            y0: 100.0,
            y1: 150.0,
            ..parent.table.bounding_box.expect("parent bounds")
        },
    );
    let expected = [&parent, &adjacent].map(|entry| (entry.table.cells.clone(), entry.grid.clone()));
    let mut strict = vec![child];
    append_bordered_tables(&mut strict, vec![parent, adjacent]);
    assert_eq!(
        strict.len(),
        2,
        "one candidate for the shared cells and one for the adjacent table"
    );
    let actual: Vec<_> = strict
        .into_iter()
        .map(|entry| (entry.table.cells, entry.grid))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn should_keep_contained_strict_candidate_with_a_distinct_cell() {
    let (mut child, parent) = nested_candidates();
    child.table.cells[3][1] = "independent value".into();
    child.grid.as_mut().expect("child grid").cells[10].content = "independent value".into();
    let expected = [&child, &parent].map(|entry| (entry.table.cells.clone(), entry.grid.clone()));
    let mut strict = vec![child];
    append_bordered_tables(&mut strict, vec![parent]);
    let actual: Vec<_> = strict
        .into_iter()
        .map(|entry| (entry.table.cells, entry.grid))
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn should_keep_identical_nested_cells_without_shared_positions() {
    for known in [false, true] {
        let (mut child, parent) = nested_candidates();
        let mut source = test_source_table(&child);
        let spans = &mut source.rows[3].cells[1].spans;
        if known {
            spans[0].bbox.x += 2.0;
        } else {
            spans.clear();
        }
        child.cell_positions = nested_candidates::cell_positions(&source, &child.table.cells);
        let expected = [&child, &parent].map(|entry| (entry.table.cells.clone(), entry.table.bounding_box));
        let mut strict = vec![child];
        append_bordered_tables(&mut strict, vec![parent]);
        let actual: Vec<_> = strict
            .into_iter()
            .map(|entry| (entry.table.cells, entry.table.bounding_box))
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn should_keep_identical_nested_cells_with_different_interior_spans() {
    let (mut child, mut parent) = nested_candidates();
    set_shared_cell_text(&mut child, &mut parent, "a b c");
    let mut child_source = test_source_table(&child);
    let mut parent_source = test_source_table(&parent);
    let child_cell = &mut child_source.rows[3].cells[1];
    let parent_cell = &mut parent_source.rows[5].cells[1];
    let bounds = child_cell.spans[0].bbox;
    let part_width = bounds.width / 4.0;
    let parts: Vec<_> = [("a", 0.0), ("b", 1.0), ("c", 3.0)]
        .into_iter()
        .map(|(text, offset)| TextSpan {
            text: text.into(),
            bbox: xberg_native_pdf::geometry::Rect {
                x: bounds.x + offset * part_width,
                width: part_width,
                ..bounds
            },
            ..Default::default()
        })
        .collect();
    child_cell.spans = parts.clone();
    parent_cell.spans = parts;
    child_cell.spans[1].bbox.x += part_width / 2.0;
    child.cell_positions = nested_candidates::cell_positions(&child_source, &child.table.cells);
    parent.cell_positions = nested_candidates::cell_positions(&parent_source, &parent.table.cells);

    let mut strict = vec![child];
    append_bordered_tables(&mut strict, vec![parent]);
    assert_eq!(strict.len(), 2, "identical outer bounds do not prove shared cell spans");
}

fn set_shared_cell_text(child: &mut NativeTable, parent: &mut NativeTable, text: &str) {
    for (entry, row) in [(child, 3), (parent, 5)] {
        entry.table.cells[row][1] = text.into();
        entry.grid.as_mut().expect("positioned grid").cells[row * 3 + 1].content = text.into();
    }
}

#[test]
fn should_keep_nested_candidates_past_the_comparison_budget() {
    let (mut child, mut parent) = nested_candidates();
    let large_cell = "x".repeat(source_members::MAX_PROOF_WORK / 3);
    set_shared_cell_text(&mut child, &mut parent, &large_cell);
    assign_test_positions(&mut child);
    assign_test_positions(&mut parent);
    assert!(child.cell_positions.is_some() && parent.cell_positions.is_some());

    let mut strict = vec![child];
    append_bordered_tables(&mut strict, vec![parent]);
    assert_eq!(
        strict.len(),
        2,
        "the shared third window is beyond the comparison budget"
    );
}

#[test]
fn should_decline_nested_cell_positions_past_the_source_byte_budget() {
    let (child, _) = nested_candidates();
    let mut source = test_source_table(&child);
    let cell = &mut source.rows[3].cells[1];
    cell.spans[0].text = "x".repeat(source_members::MAX_TABLE_TEXT_BYTES + 1);
    assert!(nested_candidates::cell_positions(&source, &child.table.cells).is_none());
}

#[test]
fn should_retain_strict_table_and_paired_grid_for_exact_same_region() {
    let bbox = control_region();
    let mut strict = vec![merge_control_table("strict", 1, Some(bbox))];
    let expected_grid = strict[0].grid.clone();
    append_bordered_tables(&mut strict, vec![merge_control_table("bordered", 1, Some(bbox))]);
    assert_eq!(strict.len(), 1);
    assert_eq!(strict[0].table.cells[0][0], "strict0");
    assert_eq!(strict[0].grid, expected_grid);
}

#[test]
fn should_keep_disjoint_partially_overlapping_and_nested_regions_in_order() {
    let bbox = control_region();
    let regions = [
        BoundingBox {
            y0: 200.0,
            y1: 300.0,
            ..bbox
        },
        BoundingBox {
            x0: 50.0,
            x1: 150.0,
            ..bbox
        },
        BoundingBox {
            x0: 20.0,
            x1: 80.0,
            ..bbox
        },
        BoundingBox {
            x1: f64::from_bits(bbox.x1.to_bits() + 1),
            ..bbox
        },
    ];
    let mut strict = vec![merge_control_table("strict", 1, Some(bbox))];
    let bordered = regions
        .into_iter()
        .enumerate()
        .map(|(index, region)| merge_control_table(&format!("extra{index}"), 1, Some(region)))
        .collect();
    append_bordered_tables(&mut strict, bordered);
    assert_eq!(strict.len(), 5);
    assert_eq!(
        strict
            .iter()
            .map(|entry| entry.table.cells[0][0].as_str())
            .collect::<Vec<_>>(),
        vec!["strict0", "extra00", "extra10", "extra20", "extra30"]
    );
    for entry in strict {
        assert_eq!(
            entry.grid.expect("paired grid retained").cells[0].content,
            entry.table.cells[0][0]
        );
    }
}

#[test]
fn should_keep_identical_geometry_on_different_pages() {
    let bbox = control_region();
    let mut strict = vec![merge_control_table("strict", 1, Some(bbox))];
    append_bordered_tables(&mut strict, vec![merge_control_table("other", 2, Some(bbox))]);
    assert_eq!(
        strict.iter().map(|entry| entry.table.page_number).collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[test]
fn should_keep_missing_nonfinite_zero_area_and_inverted_region_candidates() {
    let bbox = control_region();
    let invalid = [
        None,
        Some(BoundingBox { x0: f64::NAN, ..bbox }),
        Some(BoundingBox {
            x1: f64::INFINITY,
            ..bbox
        }),
        Some(BoundingBox { x1: 0.0, ..bbox }),
        Some(BoundingBox { y1: 0.0, ..bbox }),
    ];
    let mut cases = 0;
    for region in invalid {
        let mut strict = vec![merge_control_table("strict", 1, region)];
        append_bordered_tables(&mut strict, vec![merge_control_table("bordered", 1, region)]);
        assert_eq!(strict.len(), 2);
        assert_eq!(strict[0].table.cells[0][0], "strict0");
        assert_eq!(strict[1].table.cells[0][0], "bordered0");
        cases += 1;
    }
    assert_eq!(cases, 5);
}

#[test]
fn should_treat_signed_zero_as_same_physical_coordinate() {
    let bbox = control_region();
    let mut strict = vec![merge_control_table("strict", 1, Some(bbox))];
    append_bordered_tables(
        &mut strict,
        vec![merge_control_table(
            "bordered",
            1,
            Some(BoundingBox { x0: -0.0, ..bbox }),
        )],
    );
    assert_eq!(strict.len(), 1);
}

#[test]
fn should_preserve_bordered_only_order_without_new_internal_deduplication() {
    let bbox = control_region();
    let mut strict = Vec::new();
    append_bordered_tables(
        &mut strict,
        vec![
            merge_control_table("first", 1, Some(bbox)),
            merge_control_table("second", 1, Some(bbox)),
        ],
    );
    assert_eq!(strict.len(), 2);
    assert_eq!(strict[0].table.cells[0][0], "first0");
    assert_eq!(strict[1].table.cells[0][0], "second0");
}

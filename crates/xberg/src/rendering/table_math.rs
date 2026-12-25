//! Equations and inline marks of table-cell strings, carried as `Table::cell_annotations`.

#[cfg(any(feature = "office", test))]
use std::ops::Range;

use std::sync::Arc;

use ahash::AHashMap;

#[cfg(any(feature = "office", test))]
use crate::types::document_structure::AnnotationKind;
use crate::types::document_structure::TextAnnotation;
#[cfg(feature = "ocr")]
use crate::types::internal::InternalDocument;
use crate::types::{ArchiveEntry, ExtractedDocument, ExtractedImage, TableCellAnnotation};

#[cfg(any(feature = "office", test))]
type MathCell = (String, Vec<(Range<usize>, bool)>, Vec<TextAnnotation>);
type CellAnnotations = AHashMap<(usize, usize), Vec<TextAnnotation>>;

/// Validate `records` against `cells` and map each annotation by grid position.
///
/// A record with an out-of-bounds position, an unsupported kind or a range that does not fit its
/// cell text drops the set: a cached or edited record must not turn literal text into markup. ~keep
pub(crate) fn annotations_from_records(cells: &[Vec<String>], records: &[TableCellAnnotation]) -> CellAnnotations {
    let mut annotations = AHashMap::new();
    for record in records {
        let Some(text) = cells
            .get(record.row as usize)
            .and_then(|row| row.get(record.col as usize))
        else {
            return AHashMap::new();
        };
        let annotation = record.annotation.clone();
        let valid = if annotation.kind.math_display().is_some() {
            super::common::valid_math_annotation(text, &annotation)
        } else {
            super::table_scripts::is_renderable_annotation(text, &annotation)
        };
        if !valid {
            return AHashMap::new();
        }
        annotations
            .entry((record.row as usize, record.col as usize))
            .or_insert_with(Vec::new)
            .push(annotation);
    }
    annotations
}

/// The annotations of `table`'s cells when published on the table itself.
pub(crate) fn table_annotations(table: &crate::types::Table) -> CellAnnotations {
    annotations_from_records(&table.cells, &table.cell_annotations)
}

/// `records` ordered by cell, keeping their order within one, or none when any does not fit
/// `cells`.
pub(crate) fn validated_annotations(
    cells: &[Vec<String>],
    mut records: Vec<TableCellAnnotation>,
) -> Vec<TableCellAnnotation> {
    if annotations_from_records(cells, &records).is_empty() {
        return Vec::new();
    }
    records.sort_by_key(|record| (record.row, record.col));
    records
}

/// Clear each table's records that no renderer would apply, so none is published.
pub(crate) fn drop_invalid_cell_annotations(tables: &mut [crate::types::Table]) {
    for table in tables {
        if !table.cell_annotations.is_empty() && table_annotations(table).is_empty() {
            table.cell_annotations.clear();
        }
    }
}

/// [`drop_invalid_cell_annotations`] for every table of a result read back from a cache: the
/// document's, each page's, and those of nested image and archive results.
pub(crate) fn drop_invalid_cached_annotations(document: &mut ExtractedDocument) {
    let page_tables = document
        .pages
        .iter_mut()
        .flatten()
        .flat_map(|page| page.tables.iter_mut());
    drop_invalid_shared_annotations(document.tables.iter_mut().chain(page_tables));
    drop_invalid_nested_annotations(
        document.images.iter_mut().flatten(),
        document.children.iter_mut().flatten(),
    );
}

/// [`drop_invalid_cached_annotations`] for a structured document read back from a cache.
#[cfg(feature = "ocr")]
pub(crate) fn drop_invalid_cached_internal_annotations(document: &mut InternalDocument) {
    drop_invalid_cell_annotations(&mut document.tables);
    let page_tables = document
        .prebuilt_pages
        .iter_mut()
        .flatten()
        .flat_map(|page| page.tables.iter_mut());
    drop_invalid_shared_annotations(page_tables);
    drop_invalid_nested_annotations(document.images.iter_mut(), document.children.iter_mut().flatten());
}

fn drop_invalid_shared_annotations<'a>(tables: impl Iterator<Item = &'a mut Arc<crate::types::Table>>) {
    for table in tables {
        if !table.cell_annotations.is_empty() && table_annotations(table).is_empty() {
            Arc::make_mut(table).cell_annotations.clear();
        }
    }
}

fn drop_invalid_nested_annotations<'a>(
    images: impl Iterator<Item = &'a mut ExtractedImage>,
    children: impl Iterator<Item = &'a mut ArchiveEntry>,
) {
    for result in images.filter_map(|image| image.ocr_result.as_deref_mut()) {
        drop_invalid_cached_annotations(result);
    }
    for child in children {
        drop_invalid_cached_annotations(&mut child.result);
    }
}

/// [`crate::table_to_markdown`] for a table with `cell_annotations`, written as the document
/// renderer writes it.
pub(crate) fn render_annotated_table(table: &crate::types::Table) -> String {
    super::comrak_bridge::annotated_table_markdown(&table.cells, &table.cell_annotations, table.has_header)
}

/// Split a cell grid into its texts and the annotations of its equations and scripts, ordered by
/// cell with a cell's equations first.
#[cfg(any(feature = "office", test))]
pub(crate) fn split_cell_grid(grid: Vec<Vec<MathCell>>) -> (Vec<Vec<String>>, Vec<TableCellAnnotation>) {
    let mut math = Vec::new();
    let mut scripts = Vec::new();
    let cells = grid
        .into_iter()
        .enumerate()
        .map(|(row, values)| {
            values
                .into_iter()
                .enumerate()
                .map(|(col, (text, spans, cell_scripts))| {
                    let (row, col) = (row as u32, col as u32);
                    math.extend(spans.into_iter().map(|(range, display)| TableCellAnnotation {
                        row,
                        col,
                        annotation: TextAnnotation {
                            start: range.start as u32,
                            end: range.end as u32,
                            kind: AnnotationKind::math(display),
                        },
                    }));
                    scripts.extend(cell_scripts.into_iter().map(|annotation| TableCellAnnotation {
                        row,
                        col,
                        annotation,
                    }));
                    text
                })
                .collect()
        })
        .collect();
    math.append(&mut scripts);
    math.sort_by_key(|record| (record.row, record.col));
    (cells, math)
}

#[cfg(test)]
pub(crate) mod test_support {
    use crate::types::{Table, TableCellAnnotation};

    /// A one-cell table with one superscript record on `row`; only row 0 fits the cell grid.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn superscript_table(row: u32) -> Table {
        Table {
            cells: vec![vec!["x2".to_string()]],
            cell_annotations: vec![TableCellAnnotation {
                row,
                col: 0,
                annotation: crate::types::builder::superscript(1, 2),
            }],
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Table;
    use crate::types::internal_builder::InternalDocumentBuilder;

    fn inline_math_cell(text: &str, range: Range<usize>) -> (Vec<Vec<String>>, Vec<TableCellAnnotation>) {
        split_cell_grid(vec![vec![(text.to_string(), vec![(range, false)], Vec::new())]])
    }

    fn annotated_markdown(cells: &[Vec<String>], cell_annotations: Vec<TableCellAnnotation>) -> String {
        crate::table_to_markdown(&Table {
            cells: cells.to_vec(),
            cell_annotations,
            has_header: true,
            ..Default::default()
        })
    }

    #[test]
    fn derivation_publishes_no_records_of_a_table_holding_an_invalid_one() {
        let cells = vec![vec!["x2".to_string()]];
        let record = |row| TableCellAnnotation {
            row,
            col: 0,
            annotation: crate::types::builder::superscript(1, 2),
        };
        let mut builder = InternalDocumentBuilder::new("pdf");
        builder.push_table_from_cells(&cells, None, None);
        builder.push_table_from_cells(&cells, None, None);
        let mut document = builder.build();
        document.tables[0].cell_annotations = vec![record(0), record(1)];
        document.tables[1].cell_annotations = vec![record(0)];

        let result = crate::extraction::derive::derive_extraction_result(
            document,
            false,
            crate::core::config::OutputFormat::Markdown,
        );

        assert_eq!(result.tables.len(), 2);
        assert_eq!(result.tables[0].cell_annotations, Vec::new());
        assert_eq!(result.tables[1].cell_annotations, vec![record(0)]);
    }

    #[test]
    fn annotated_cells_stay_plain_and_render_like_the_document() {
        let text = "É $cash$ $\\alpha$";
        let start = "É $cash$ ".len();
        let (cells, mut annotations) = inline_math_cell(text, start..text.len());
        let rows = vec![
            vec![cells[0][0].clone(), "G|H\nI*J".to_string()],
            vec!["x2".to_string(), "y".to_string()],
        ];
        annotations.push(TableCellAnnotation {
            row: 1,
            col: 0,
            annotation: crate::types::builder::superscript(1, 2),
        });
        let mut builder = InternalDocumentBuilder::new("docx");
        let element = builder.push_annotated_table(&rows, annotations.clone(), &[], None, None);
        builder.merge_attribute(
            element,
            crate::types::internal::HARD_LINE_BREAKS_ATTRIBUTE,
            String::new(),
        );
        let document = builder.build();
        let table = &document.tables[0];
        assert_eq!(table.cells, rows, "cells stay plain");
        assert_eq!(table.cell_annotations, annotations);
        let rendered = super::super::render_markdown(&document);
        assert!(rendered.contains("x<sup>2</sup>"), "{rendered}");
        assert_eq!(crate::table_to_markdown(table).trim_end(), rendered.trim_end());
    }

    #[test]
    fn should_create_math_nodes_only_from_provenance_gh2256() {
        let text = "É $cash$ $\\alpha$";
        let start = "É $cash$ ".len();
        let (cells, annotations) = inline_math_cell(text, start..text.len());
        let mut builder = InternalDocumentBuilder::new("docx");
        builder.push_annotated_table(&cells, annotations, &[], None, None);
        let document = builder.build();
        let arena = comrak::Arena::new();
        let ast = super::super::comrak_bridge::build_comrak_ast(&document, &arena);
        let math: Vec<_> = ast
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                comrak::nodes::NodeValue::Math(value) => Some(value.literal.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(math, ["\\alpha"]);
        let rendered = super::super::render_markdown(&document);
        let parsed_arena = comrak::Arena::new();
        let parsed = comrak::parse_document(&parsed_arena, &rendered, &super::super::markdown::comrak_options());
        let reparsed_math: Vec<_> = parsed
            .descendants()
            .filter_map(|node| match &node.data.borrow().value {
                comrak::nodes::NodeValue::Math(value) => Some(value.literal.clone()),
                _ => None,
            })
            .collect();
        assert!(reparsed_math.iter().any(|literal| literal == "\\alpha"), "{rendered}");
        assert!(document.elements[0].public_attributes().is_none());
        let restored = serde_json::from_str(&serde_json::to_string(&document).unwrap()).unwrap();
        assert_eq!(
            super::super::render_markdown(&document),
            super::super::render_markdown(&restored)
        );
    }

    #[test]
    fn should_keep_a_pipe_in_cell_math_inside_its_cell() {
        let text = "$|x|$";
        let (cells, annotations) = inline_math_cell(text, 0..text.len());
        let mut builder = InternalDocumentBuilder::new("docx");
        builder.push_annotated_table(
            &[
                vec![cells[0][0].clone(), "G".to_string()],
                vec!["H".to_string(), "b".to_string()],
            ],
            annotations,
            &[],
            None,
            None,
        );
        let rendered = super::super::render_markdown(&builder.build());
        let arena = comrak::Arena::new();
        let parsed = comrak::parse_document(&arena, &rendered, &super::super::markdown::comrak_options());
        let cells = parsed
            .descendants()
            .filter(|node| matches!(node.data.borrow().value, comrak::nodes::NodeValue::TableCell))
            .count();
        assert_eq!(cells, 4, "{rendered}");
        assert!(rendered.contains("$\\|x\\|$"), "{rendered}");
        let second_row_cell = parsed
            .descendants()
            .filter(|node| matches!(node.data.borrow().value, comrak::nodes::NodeValue::TableCell))
            .nth(3)
            .and_then(|cell| cell.first_child())
            .map(|child| format!("{:?}", child.data.borrow().value));
        assert!(
            second_row_cell.is_some_and(|value| value.contains("\"b\"")),
            "{rendered}"
        );
    }

    #[test]
    fn should_reject_invalid_cached_cell_math_provenance_gh2256() {
        let text = "é $x$";
        let (cells, valid) = inline_math_cell(text, "é ".len()..text.len());
        assert_eq!(annotations_from_records(&cells, &valid).len(), 1);
        for (field, invalid) in [("row", 1), ("col", 1), ("start", 1), ("end", 99)] {
            let mut records = valid.clone();
            match field {
                "row" => records[0].row = invalid,
                "col" => records[0].col = invalid,
                "start" => records[0].annotation.start = invalid,
                _ => records[0].annotation.end = invalid,
            }
            assert!(annotations_from_records(&cells, &records).is_empty(), "{field}");
            assert!(validated_annotations(&cells, records).is_empty(), "{field}");
        }
    }

    #[test]
    fn should_keep_a_cell_line_break_beside_a_cell_script_gh3505() {
        let cells = vec![vec!["a\nb".to_string(), "H2O".to_string()]];
        let annotations = vec![TableCellAnnotation {
            row: 0,
            col: 1,
            annotation: crate::types::builder::subscript(1, 2),
        }];
        let plain = super::super::common::render_table_markdown(&[vec!["a\nb".to_string(), "H2O".to_string()]]);
        assert!(plain.contains("a<br>b"), "{plain}");
        assert_eq!(
            annotated_markdown(&cells, annotations).lines().next(),
            Some("| a<br>b | H<sub>2</sub>O |")
        );
    }

    #[test]
    fn should_not_treat_plain_dollar_text_as_cell_math_gh2256() {
        let cells = vec![vec!["$\\alpha$ and $5".to_string()]];
        assert_eq!(
            annotated_markdown(&cells, Vec::new()),
            super::super::common::render_table_markdown(&cells)
        );
    }
}

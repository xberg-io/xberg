//! Private provenance for equations inside table-cell strings.

#[cfg(any(feature = "office", test))]
use std::ops::Range;

use ahash::AHashMap;
use serde::{Deserialize, Serialize};

#[cfg(any(feature = "office", test))]
use crate::types::document_structure::AnnotationKind;
use crate::types::document_structure::TextAnnotation;
use crate::types::internal_builder::InternalDocumentBuilder;

pub(crate) const TABLE_CELL_MATH_ATTRIBUTE: &str = "xberg:internal:table-cell-math";

#[cfg(any(feature = "office", test))]
type MathCell = (String, Vec<(Range<usize>, bool)>, Vec<TextAnnotation>);
type CellAnnotations = AHashMap<(usize, usize), Vec<TextAnnotation>>;

#[derive(Serialize, Deserialize)]
struct CellMathAnnotation {
    row: usize,
    col: usize,
    annotation: TextAnnotation,
}

/// A table's encoded cell equations and cell scripts, each `None` when its cells hold none.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct EncodedCellAnnotations {
    pub math: Option<String>,
    pub scripts: Option<String>,
}

impl EncodedCellAnnotations {
    /// The table's Markdown with these equations and scripts, as the renderer writes them.
    #[cfg(test)]
    pub(crate) fn render_markdown(&self, cells: &[Vec<String>]) -> String {
        self.render_markdown_escaped(cells, true, true)
    }

    /// [`Self::render_markdown`] with `escape_markdown` as the document renderer applies it.
    fn render_markdown_escaped(&self, cells: &[Vec<String>], has_header: bool, escape_markdown: bool) -> String {
        if self.math.is_none() && self.scripts.is_none() {
            return super::common::render_cells_markdown(cells, has_header);
        }
        let mut builder = InternalDocumentBuilder::new("docx");
        let element = builder.push_annotated_table(cells, self.clone(), &[], None, None);
        // The plain table writer keeps a cell's line break as `<br>`; the AST writer only with this. ~keep
        if cells.iter().flatten().any(|cell| cell.contains('\n')) {
            builder.merge_attribute(
                element,
                crate::types::internal::HARD_LINE_BREAKS_ATTRIBUTE,
                String::new(),
            );
        }
        let mut doc = builder.build();
        doc.escape_markdown = escape_markdown;
        for table in &mut doc.tables {
            table.has_header = has_header;
        }
        super::render_markdown(&doc)
    }

    /// Record the annotations on the table element at `element_index`.
    pub(crate) fn attach(self, builder: &mut InternalDocumentBuilder, element_index: u32) {
        if let Some(math) = self.math {
            builder.merge_attribute(element_index, TABLE_CELL_MATH_ATTRIBUTE, math);
        }
        if let Some(scripts) = self.scripts {
            builder.merge_attribute(
                element_index,
                super::table_scripts::TABLE_CELL_SCRIPTS_ATTRIBUTE,
                scripts,
            );
        }
    }
}

/// Validate `records` against `cells` and map each annotation by grid position.
///
/// A record with an out-of-bounds position, an unsupported kind or a range that does not fit its
/// cell text drops the set, matching the cached internal attribute validation. ~keep
pub(crate) fn annotations_from_records(
    cells: &[Vec<String>],
    records: &[crate::types::TableCellAnnotation],
) -> AHashMap<(usize, usize), Vec<TextAnnotation>> {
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
pub(crate) fn table_annotations(table: &crate::types::Table) -> AHashMap<(usize, usize), Vec<TextAnnotation>> {
    annotations_from_records(&table.cells, &table.cell_annotations)
}

/// Publish each table element's cell equations and inline markup as `Table::cell_annotations`,
/// leaving `cells` as plain text. A table without such an element keeps what it has. ~keep
pub(crate) fn publish_cell_annotations(doc: &mut crate::types::internal::InternalDocument) {
    for element in &doc.elements {
        let crate::types::internal::ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        let Some(table) = doc.tables.get_mut(table_index as usize) else {
            continue;
        };
        let attributes = element.attributes.as_ref();
        let mut annotations = read_annotations(attributes, &table.cells);
        for (cell, scripts) in super::table_scripts::read_annotations(attributes, &table.cells) {
            annotations.entry(cell).or_default().extend(scripts);
        }
        if annotations.is_empty() {
            continue;
        }
        let mut annotations: Vec<_> = annotations.into_iter().collect();
        annotations.sort_unstable_by_key(|(position, _)| *position);
        table.cell_annotations = annotations
            .into_iter()
            .flat_map(|((row, col), in_cell)| {
                in_cell
                    .into_iter()
                    .map(move |annotation| crate::types::TableCellAnnotation {
                        row: row as u32,
                        col: col as u32,
                        annotation,
                    })
            })
            .collect();
    }
}

/// [`crate::table_to_markdown`] for a table with `cell_annotations`, written as the document
/// renderer writes it.
pub(crate) fn render_annotated_table(table: &crate::types::Table) -> String {
    let mut math = Vec::new();
    let mut scripts = Vec::new();
    for record in &table.cell_annotations {
        let (row, col) = (record.row as usize, record.col as usize);
        let annotation = record.annotation.clone();
        if annotation.kind.math_display().is_some() {
            math.push(CellMathAnnotation { row, col, annotation });
        } else {
            scripts.push(super::table_scripts::CellScriptAnnotation { row, col, annotation });
        }
    }
    let encoded = EncodedCellAnnotations {
        math: (!math.is_empty())
            .then(|| serde_json::to_string(&math).expect("table math annotations contain only serializable values")),
        scripts: (!scripts.is_empty()).then(|| {
            serde_json::to_string(&scripts).expect("table script annotations contain only serializable values")
        }),
    };
    encoded.render_markdown_escaped(&table.cells, table.has_header, true)
}

/// Split a cell grid into its texts and their encoded equation provenance and script annotations.
#[cfg(any(feature = "office", test))]
pub(crate) fn split_cell_grid(grid: Vec<Vec<MathCell>>) -> (Vec<Vec<String>>, EncodedCellAnnotations) {
    let mut annotations = Vec::new();
    let mut scripts = Vec::new();
    let cells = grid
        .into_iter()
        .enumerate()
        .map(|(row, values)| {
            values
                .into_iter()
                .enumerate()
                .map(|(col, (text, spans, cell_scripts))| {
                    annotations.extend(spans.into_iter().map(|(range, display)| CellMathAnnotation {
                        row,
                        col,
                        annotation: TextAnnotation {
                            start: range.start as u32,
                            end: range.end as u32,
                            kind: AnnotationKind::math(display),
                        },
                    }));
                    scripts.extend(
                        cell_scripts
                            .into_iter()
                            .map(|annotation| super::table_scripts::CellScriptAnnotation { row, col, annotation }),
                    );
                    text
                })
                .collect()
        })
        .collect();
    let encoded = (!annotations.is_empty())
        .then(|| serde_json::to_string(&annotations).expect("table math annotations contain only serializable values"));
    let scripts = (!scripts.is_empty())
        .then(|| serde_json::to_string(&scripts).expect("table script annotations contain only serializable values"));
    (cells, EncodedCellAnnotations { math: encoded, scripts })
}

pub(crate) fn read_annotations(
    attributes: Option<&AHashMap<String, String>>,
    cells: &[Vec<String>],
) -> CellAnnotations {
    let Some(encoded) = attributes.and_then(|values| values.get(TABLE_CELL_MATH_ATTRIBUTE)) else {
        return AHashMap::new();
    };
    // ~keep A cached private attribute is untrusted; malformed provenance must leave cell text literal.
    let Ok(records) = serde_json::from_str::<Vec<CellMathAnnotation>>(encoded) else {
        return AHashMap::new();
    };
    let mut annotations = AHashMap::new();
    for record in records {
        let Some(text) = cells.get(record.row).and_then(|row| row.get(record.col)) else {
            return AHashMap::new();
        };
        if !super::common::valid_math_annotation(text, &record.annotation) {
            return AHashMap::new();
        }
        annotations
            .entry((record.row, record.col))
            .or_insert_with(Vec::new)
            .push(record.annotation);
    }
    annotations
}

#[cfg(test)]
mod tests {
    use super::*;

    fn math_only(math: String) -> EncodedCellAnnotations {
        EncodedCellAnnotations {
            math: Some(math),
            scripts: None,
        }
    }

    fn encoded_inline_cell(text: &str, range: Range<usize>) -> (Vec<Vec<String>>, String) {
        let (cells, encoded) = split_cell_grid(vec![vec![(text.to_string(), vec![(range, false)], Vec::new())]]);
        assert_eq!(encoded.scripts, None);
        (cells, encoded.math.unwrap())
    }

    #[test]
    fn annotated_cells_stay_plain_and_render_like_the_stored_markdown() {
        let text = "É $cash$ $\\alpha$";
        let start = "É $cash$ ".len();
        let (cells, encoded) = encoded_inline_cell(text, start..text.len());
        let (_, scripts) = split_cell_grid(vec![vec![(
            "x2".to_string(),
            Vec::new(),
            vec![crate::types::builder::superscript(1, 2)],
        )]]);
        let rows = vec![
            vec![cells[0][0].clone(), "G|H\nI*J".to_string()],
            vec!["x2".to_string(), "y".to_string()],
        ];
        let scripts = scripts.scripts.expect("a script").replace("\"row\":0", "\"row\":1");
        let annotations = EncodedCellAnnotations {
            math: Some(encoded),
            scripts: Some(scripts),
        };
        let stored = annotations.render_markdown(&rows);
        let mut builder = InternalDocumentBuilder::new("docx");
        builder.push_annotated_table(&rows, annotations, &[], None, None);
        let mut document = builder.build();
        publish_cell_annotations(&mut document);
        let table = &document.tables[0];
        assert_eq!(table.cells, rows, "cells stay plain");
        let positions: Vec<_> = table.cell_annotations.iter().map(|a| (a.row, a.col)).collect();
        assert_eq!(positions, [(0, 0), (1, 0)]);
        assert!(stored.contains("x<sup>2</sup>"), "{stored}");
        assert_eq!(crate::table_to_markdown(table), stored);
    }

    #[test]
    fn should_create_math_nodes_only_from_provenance_gh2256() {
        let text = "É $cash$ $\\alpha$";
        let start = "É $cash$ ".len();
        let (cells, encoded) = encoded_inline_cell(text, start..text.len());
        let mut builder = InternalDocumentBuilder::new("docx");
        builder.push_annotated_table(&cells, math_only(encoded), &[], None, None);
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
        let (cells, encoded) = encoded_inline_cell(text, 0..text.len());
        let mut builder = InternalDocumentBuilder::new("docx");
        builder.push_annotated_table(
            &[
                vec![cells[0][0].clone(), "G".to_string()],
                vec!["H".to_string(), "b".to_string()],
            ],
            math_only(encoded),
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
        let (cells, encoded) = encoded_inline_cell(text, "é ".len()..text.len());
        let mut attributes = AHashMap::new();
        attributes.insert(TABLE_CELL_MATH_ATTRIBUTE.to_string(), encoded.clone());
        assert_eq!(read_annotations(Some(&attributes), &cells).len(), 1);
        let valid: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        for (field, invalid) in [("row", 1), ("col", 1), ("start", 1), ("end", 99)] {
            let mut value = valid.clone();
            value[0]["annotation"][field] = invalid.into();
            if field == "row" || field == "col" {
                value[0][field] = invalid.into();
            }
            attributes.insert(TABLE_CELL_MATH_ATTRIBUTE.to_string(), value.to_string());
            assert!(read_annotations(Some(&attributes), &cells).is_empty(), "{field}");
        }
        attributes.insert(TABLE_CELL_MATH_ATTRIBUTE.to_string(), "not JSON".to_string());
        assert!(read_annotations(Some(&attributes), &cells).is_empty());
    }

    #[test]
    fn should_keep_a_cell_line_break_beside_a_cell_script_gh3505() {
        let cells = vec![vec!["a\nb".to_string(), "H2O".to_string()]];
        let scripts = vec![crate::rendering::table_scripts::CellScriptAnnotation {
            row: 0,
            col: 1,
            annotation: crate::types::builder::subscript(1, 2),
        }];
        let annotations = EncodedCellAnnotations {
            math: None,
            scripts: Some(serde_json::to_string(&scripts).unwrap()),
        };
        let plain = super::super::common::render_table_markdown(&[vec!["a\nb".to_string(), "H2O".to_string()]]);
        assert!(plain.contains("a<br>b"), "{plain}");
        assert_eq!(
            annotations.render_markdown(&cells).lines().next(),
            Some("| a<br>b | H<sub>2</sub>O |")
        );
    }

    #[test]
    fn should_not_treat_plain_dollar_text_as_cell_math_gh2256() {
        let cells = vec![vec!["$\\alpha$ and $5".to_string()]];
        assert!(read_annotations(None, &cells).is_empty());
        assert_eq!(
            EncodedCellAnnotations::default().render_markdown(&cells),
            super::super::common::render_table_markdown(&cells)
        );
    }

    #[test]
    fn plain_cells_without_a_header_render_every_row_as_body() {
        let cells = vec![
            vec!["a".to_string(), "b".to_string()],
            vec!["c".to_string(), "d".to_string()],
        ];
        let rendered = EncodedCellAnnotations::default().render_markdown_escaped(&cells, false, true);
        assert_eq!(rendered, super::super::common::render_cells_markdown(&cells, false));
        assert_ne!(rendered, EncodedCellAnnotations::default().render_markdown(&cells));
    }
}

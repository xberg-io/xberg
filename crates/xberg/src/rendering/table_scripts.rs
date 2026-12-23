//! Private inline annotations for plain table-cell strings.

use ahash::AHashMap;
use serde::{Deserialize, Serialize};

use crate::types::{AnnotationKind, TextAnnotation};

pub(crate) const TABLE_CELL_SCRIPTS_ATTRIBUTE: &str = "xberg:internal:table-cell-scripts";

/// Private delimiters that carry a PDF table cell's sub/superscript ranges through table
/// reconstruction as plain cell text. They are removed again into [`CellScriptAnnotation`]s
/// before the grid reaches validation or output. They sit beyond the math sentinels'
/// U+FDD0..U+FDD3 range so the two never collide.
#[cfg(feature = "pdf")]
pub(crate) const SUPERSCRIPT_OPEN: char = '\u{FDD4}';
#[cfg(feature = "pdf")]
pub(crate) const SUPERSCRIPT_CLOSE: char = '\u{FDD5}';
#[cfg(feature = "pdf")]
pub(crate) const SUBSCRIPT_OPEN: char = '\u{FDD6}';
#[cfg(feature = "pdf")]
pub(crate) const SUBSCRIPT_CLOSE: char = '\u{FDD7}';

#[cfg(feature = "pdf")]
pub(crate) fn is_script_sentinel(character: char) -> bool {
    matches!(
        character,
        SUPERSCRIPT_OPEN | SUPERSCRIPT_CLOSE | SUBSCRIPT_OPEN | SUBSCRIPT_CLOSE
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn contains_script_sentinel(text: &str) -> bool {
    text.contains(is_script_sentinel)
}

/// Length of `text` in bytes with the script sentinels left out, for box interpolation.
#[cfg(feature = "pdf")]
pub(crate) fn script_free_byte_len(text: &str) -> usize {
    text.chars()
        .filter(|&character| !is_script_sentinel(character))
        .map(char::len_utf8)
        .sum()
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CellScriptAnnotation {
    pub row: usize,
    pub col: usize,
    pub annotation: TextAnnotation,
}

/// Lift script sentinels out of `cells` into annotations, leaving plain cell text.
///
/// An unmatched sentinel is dropped rather than left in the text; a range that would be empty is
/// ignored. The returned annotations point into the stripped cell strings.
#[cfg(feature = "pdf")]
pub(crate) fn take_cell_script_markup(cells: &mut [Vec<String>]) -> Vec<CellScriptAnnotation> {
    let mut annotations: Vec<CellScriptAnnotation> = Vec::new();
    for (row, cells) in cells.iter_mut().enumerate() {
        for (col, cell) in cells.iter_mut().enumerate() {
            if !contains_script_sentinel(cell) {
                continue;
            }
            let mut text = String::with_capacity(cell.len());
            let mut open: Option<(usize, AnnotationKind)> = None;
            for character in cell.chars() {
                match character {
                    SUPERSCRIPT_OPEN | SUBSCRIPT_OPEN => {
                        let kind = if character == SUPERSCRIPT_OPEN {
                            AnnotationKind::Superscript
                        } else {
                            AnnotationKind::Subscript
                        };
                        open = Some((text.len(), kind));
                    }
                    SUPERSCRIPT_CLOSE | SUBSCRIPT_CLOSE => {
                        if let Some((start, kind)) = open.take()
                            && start < text.len()
                        {
                            let end = text.len();
                            match annotations.last_mut() {
                                Some(last)
                                    if last.row == row
                                        && last.col == col
                                        && last.annotation.kind == kind
                                        && last.annotation.end as usize == start =>
                                {
                                    last.annotation.end = end as u32;
                                }
                                _ => annotations.push(CellScriptAnnotation {
                                    row,
                                    col,
                                    annotation: TextAnnotation {
                                        start: start as u32,
                                        end: end as u32,
                                        kind,
                                    },
                                }),
                            }
                        }
                    }
                    _ => text.push(character),
                }
            }
            *cell = text;
        }
    }
    annotations
}

/// Whether `annotation` is an inline mark a table cell can render and its byte range fits `text`.
pub(crate) fn is_renderable_annotation(text: &str, annotation: &TextAnnotation) -> bool {
    matches!(
        annotation.kind,
        AnnotationKind::Bold
            | AnnotationKind::Italic
            | AnnotationKind::Code
            | AnnotationKind::Link { .. }
            | AnnotationKind::Highlight
            | AnnotationKind::Underline
            | AnnotationKind::Strikethrough
            | AnnotationKind::Subscript
            | AnnotationKind::Superscript
    ) && annotation.start < annotation.end
        && text.get(annotation.start as usize..annotation.end as usize).is_some()
}

pub(crate) fn read_annotations(
    attributes: Option<&AHashMap<String, String>>,
    cells: &[Vec<String>],
) -> AHashMap<(usize, usize), Vec<TextAnnotation>> {
    let Some(encoded) = attributes.and_then(|values| values.get(TABLE_CELL_SCRIPTS_ATTRIBUTE)) else {
        return AHashMap::new();
    };
    // ~keep Cached internal metadata must not turn malformed ranges or literal text into formatting.
    let Ok(records) = serde_json::from_str::<Vec<CellScriptAnnotation>>(encoded) else {
        return AHashMap::new();
    };
    let mut annotations = AHashMap::new();
    for record in records {
        let Some(text) = cells.get(record.row).and_then(|row| row.get(record.col)) else {
            return AHashMap::new();
        };
        let annotation = record.annotation;
        if !is_renderable_annotation(text, &annotation) {
            return AHashMap::new();
        }
        annotations
            .entry((record.row, record.col))
            .or_insert_with(Vec::new)
            .push(annotation);
    }
    annotations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reject_invalid_cached_table_script_ranges_gh2275() {
        let cells = vec![vec!["é109".to_string()]];
        let valid = CellScriptAnnotation {
            row: 0,
            col: 0,
            annotation: crate::types::builder::superscript(4, 5),
        };
        let encoded = serde_json::to_string(&[valid]).unwrap();
        let mut attributes = AHashMap::from_iter([(TABLE_CELL_SCRIPTS_ATTRIBUTE.to_string(), encoded.clone())]);
        assert_eq!(read_annotations(Some(&attributes), &cells).len(), 1);
        let valid: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        for (field, invalid) in [("row", 1), ("col", 1), ("start", 1), ("end", 99), ("end", 4)] {
            let mut value = valid.clone();
            if field == "row" || field == "col" {
                value[0][field] = invalid.into();
            } else {
                value[0]["annotation"][field] = invalid.into();
            }
            attributes.insert(TABLE_CELL_SCRIPTS_ATTRIBUTE.to_string(), value.to_string());
            assert!(
                read_annotations(Some(&attributes), &cells).is_empty(),
                "{field}={invalid}"
            );
        }
        attributes.insert(TABLE_CELL_SCRIPTS_ATTRIBUTE.to_string(), "not JSON".to_string());
        assert!(read_annotations(Some(&attributes), &cells).is_empty());
    }
}

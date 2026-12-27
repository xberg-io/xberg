//! Private inline annotations for plain table-cell strings.

#[cfg(feature = "pdf")]
use crate::types::TableCellAnnotation;
use crate::types::{AnnotationKind, TextAnnotation};

/// Private delimiters that carry a PDF table cell's sub/superscript ranges through table
/// reconstruction as plain cell text. They are removed again into [`TableCellAnnotation`]s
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

/// Lift script sentinels out of `cells` into annotations, leaving plain cell text.
///
/// An unmatched sentinel is dropped rather than left in the text; a range that would be empty is
/// ignored. The returned annotations point into the stripped cell strings.
#[cfg(feature = "pdf")]
pub(crate) fn take_cell_script_markup(cells: &mut [Vec<String>]) -> Vec<TableCellAnnotation> {
    let mut annotations: Vec<TableCellAnnotation> = Vec::new();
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
                                    if last.row as usize == row
                                        && last.col as usize == col
                                        && last.annotation.kind == kind
                                        && last.annotation.end as usize == start =>
                                {
                                    last.annotation.end = end as u32;
                                }
                                _ => annotations.push(TableCellAnnotation {
                                    row: row as u32,
                                    col: col as u32,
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
    (matches!(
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
    ) || crate::types::internal::annotated_picture(&annotation.kind).is_some()
        || crate::types::internal::is_raw_inline_annotation(&annotation.kind)
        || crate::types::internal::is_inserted_annotation(&annotation.kind))
        && annotation.start < annotation.end
        && text.get(annotation.start as usize..annotation.end as usize).is_some()
}

#[cfg(test)]
mod tests {
    use crate::rendering::table_math::annotations_from_records;
    use crate::types::TableCellAnnotation;

    #[test]
    fn should_reject_invalid_cached_table_script_ranges_gh2275() {
        let cells = vec![vec!["é109".to_string()]];
        let valid = TableCellAnnotation {
            row: 0,
            col: 0,
            annotation: crate::types::builder::superscript(4, 5),
        };
        assert_eq!(annotations_from_records(&cells, std::slice::from_ref(&valid)).len(), 1);
        for (field, invalid) in [("row", 1), ("col", 1), ("start", 1), ("end", 99), ("end", 4)] {
            let mut record = valid.clone();
            match field {
                "row" => record.row = invalid,
                "col" => record.col = invalid,
                "start" => record.annotation.start = invalid,
                _ => record.annotation.end = invalid,
            }
            assert!(
                annotations_from_records(&cells, &[record]).is_empty(),
                "{field}={invalid}"
            );
        }
    }
}

//! Validation of inline annotations on table-cell text.

use ahash::AHashMap;

use crate::types::TableCellAnnotation;
use crate::types::document_structure::{AnnotationKind, TextAnnotation};

pub(crate) fn annotated_math<'a>(span: &'a str, kind: &AnnotationKind) -> Option<(&'a str, bool)> {
    let display = kind.math_display()?;
    if !display && span.starts_with("$$") {
        return None;
    }
    let delimiter = if display { "$$" } else { "$" };
    let literal = span.strip_prefix(delimiter)?.strip_suffix(delimiter)?;
    if literal.is_empty() || literal.starts_with('$') {
        return None;
    }
    if let Some(prefix) = literal.strip_suffix('$') {
        let backslashes = prefix.bytes().rev().take_while(|byte| *byte == b'\\').count();
        if backslashes.is_multiple_of(2) {
            return None;
        }
    }
    Some((literal, display))
}

pub(crate) fn valid_math_annotation(text: &str, annotation: &TextAnnotation) -> bool {
    text.get(annotation.start as usize..annotation.end as usize)
        .and_then(|span| annotated_math(span, &annotation.kind))
        .is_some()
}

/// Whether `annotation` is an inline mark a table cell can render and its byte range fits `text`.
fn is_renderable_annotation(text: &str, annotation: &TextAnnotation) -> bool {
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
            valid_math_annotation(text, &annotation)
        } else {
            is_renderable_annotation(text, &annotation)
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

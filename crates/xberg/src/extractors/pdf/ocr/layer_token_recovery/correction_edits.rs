//! Ordered edits for a layer-token correction across the read's representations.

use super::{replace_token, surfaces_agree};
use crate::extractors::pdf::reconcile::span_edit::{self, ReadSurfaces, SpanEdit};
use crate::types::{ExtractedDocument, Table};

enum CorrectionEdit {
    Read(Vec<SpanEdit>),
    TableCell {
        table: usize,
        row: usize,
        column: usize,
        text: String,
    },
    TableColumn {
        table: usize,
        column: usize,
        text: String,
    },
    DocumentCell {
        table: usize,
        row: usize,
        column: usize,
        text: String,
    },
    PrebuiltWord {
        word: usize,
        text: String,
    },
}

/// Plan against the current read, after any preceding correction has been applied.
fn plan(read: &ExtractedDocument, from: &str, to: &str) -> Option<Vec<CorrectionEdit>> {
    surfaces_agree(read, from)?;
    let mut edits = Vec::new();
    let mut spans = Vec::new();
    if let Some(text) = replacement(&read.content, from, to) {
        spans.push(SpanEdit::Text {
            range: 0..read.content.len(),
            replacement: text,
        });
    }
    for (index, word) in read.ocr_elements.iter().enumerate() {
        if let Some(text) = replacement(&word.text, from, to) {
            let mut word = word.clone();
            word.text = text;
            spans.push(SpanEdit::WordRange {
                range: index..index + 1,
                replacement: vec![word],
            });
        }
    }
    edits.push(CorrectionEdit::Read(spans));
    for (table, value) in read.tables.iter().enumerate() {
        for (row, column, cell) in cells(value) {
            if let Some(text) = replacement(cell, from, to) {
                edits.push(CorrectionEdit::TableCell {
                    table,
                    row,
                    column,
                    text,
                });
            }
        }
        for (column, cell) in value.columns.iter().flatten().enumerate() {
            if let Some(text) = replacement(cell, from, to) {
                edits.push(CorrectionEdit::TableColumn { table, column, text });
            }
        }
    }
    if let Some(document) = read.ocr_internal_document.as_ref() {
        let spans = document
            .elements
            .iter()
            .enumerate()
            .filter_map(|(element, value)| {
                Some(SpanEdit::ElementText {
                    element,
                    range: 0..value.text.len(),
                    replacement: replacement(&value.text, from, to)?,
                })
            })
            .collect();
        edits.push(CorrectionEdit::Read(spans));
        for (word, value) in document.prebuilt_ocr_elements.iter().flatten().enumerate() {
            if let Some(text) = replacement(&value.text, from, to) {
                edits.push(CorrectionEdit::PrebuiltWord { word, text });
            }
        }
        for (table, value) in document.tables.iter().enumerate() {
            for (row, column, cell) in cells(value) {
                if let Some(text) = replacement(cell, from, to) {
                    edits.push(CorrectionEdit::DocumentCell {
                        table,
                        row,
                        column,
                        text,
                    });
                }
            }
        }
    }
    Some(edits)
}

fn cells(table: &Table) -> impl Iterator<Item = (usize, usize, &str)> {
    table.cells.iter().enumerate().flat_map(|(row, cells)| {
        cells
            .iter()
            .enumerate()
            .map(move |(column, cell)| (row, column, cell.as_str()))
    })
}

fn replacement(text: &str, from: &str, to: &str) -> Option<String> {
    if !text.contains(from) {
        return None;
    }
    let mut text = text.to_owned();
    (replace_token(&mut text, from, to) > 0).then_some(text)
}

fn apply(read: &mut ExtractedDocument, edits: Vec<CorrectionEdit>) {
    for edit in edits {
        match edit {
            CorrectionEdit::Read(spans) => span_edit::apply(ReadSurfaces::of(read), spans),
            CorrectionEdit::TableCell {
                table,
                row,
                column,
                text,
            } => {
                std::sync::Arc::make_mut(&mut read.tables[table]).cells[row][column] = text;
            }
            CorrectionEdit::TableColumn { table, column, text } => {
                if let Some(columns) = &mut std::sync::Arc::make_mut(&mut read.tables[table]).columns {
                    columns[column] = text;
                }
            }
            CorrectionEdit::DocumentCell {
                table,
                row,
                column,
                text,
            } => {
                if let Some(document) = read.ocr_internal_document.as_mut() {
                    document.tables[table].cells[row][column] = text;
                }
            }
            CorrectionEdit::PrebuiltWord { word, text } => {
                if let Some(words) = read
                    .ocr_internal_document
                    .as_mut()
                    .and_then(|document| document.prebuilt_ocr_elements.as_mut())
                {
                    words[word].text = text;
                }
            }
        }
    }
}

/// Apply a correction only when the current surfaces agree about its ownership.
pub(super) fn correct(read: &mut ExtractedDocument, from: &str, to: &str) -> bool {
    let Some(edits) = plan(read, from, to) else {
        return false;
    };
    apply(read, edits);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::{OcrBoundingGeometry, OcrConfidence, OcrElement, OcrElementLevel, Table};

    fn word(text: &str) -> OcrElement {
        OcrElement {
            text: text.to_owned(),
            geometry: OcrBoundingGeometry::Rectangle {
                left: 0,
                top: 0,
                width: 60,
                height: 20,
            },
            confidence: OcrConfidence {
                detection: None,
                recognition: 0.9,
            },
            level: OcrElementLevel::Word,
            rotation: None,
            page_number: 1,
            parent_id: None,
            backend_metadata: Default::default(),
        }
    }

    fn read() -> ExtractedDocument {
        let table = Table {
            cells: vec![vec!["BOX92Q".into()]],
            columns: Some(vec!["BOX92Q".into()]),
            page_number: 1,
            ..Default::default()
        };
        let words = vec![word("BOX92Q"), word("BOX92Q")];
        let mut document = InternalDocument::new("ocr");
        document
            .elements
            .push(InternalElement::text(ElementKind::Paragraph, "BOX92Q", 0));
        document.tables.push(table.clone());
        document.prebuilt_ocr_elements = Some(words.clone());
        ExtractedDocument {
            content: "BOX92Q\n\n| BOX92Q |".into(),
            ocr_elements: words,
            tables: vec![std::sync::Arc::new(table)],
            ocr_internal_document: Some(document),
            ..Default::default()
        }
    }

    #[test]
    fn plans_all_surfaces_without_mutating_then_applies_in_order() {
        let mut read = read();
        let edits = plan(&read, "BOX92Q", "B0X92Q").expect("all surfaces agree");
        assert_eq!(read.content, "BOX92Q\n\n| BOX92Q |");
        assert_eq!(read.tables[0].cells[0][0], "BOX92Q");
        apply(&mut read, edits);
        assert_eq!(read.content, "B0X92Q\n\n| B0X92Q |");
        assert!(read.ocr_elements.iter().all(|word| word.text == "B0X92Q"));
        assert_eq!(read.tables[0].cells[0][0], "B0X92Q");
        assert_eq!(read.tables[0].columns.as_ref().unwrap()[0], "B0X92Q");
        let document = read.ocr_internal_document.as_ref().unwrap();
        assert_eq!(document.elements[0].text, "B0X92Q");
        assert_eq!(document.tables[0].cells[0][0], "B0X92Q");
        assert!(
            document
                .prebuilt_ocr_elements
                .as_ref()
                .unwrap()
                .iter()
                .all(|word| word.text == "B0X92Q")
        );
    }

    #[test]
    fn cancellation_keeps_only_the_applied_correction_prefix() {
        let mut read = read();
        let polls = std::cell::Cell::new(0);
        let cancelled = || {
            polls.set(polls.get() + 1);
            polls.get() > 1
        };
        assert!(super::super::apply(
            &mut read,
            &[("BOX92Q".into(), "B0X92Q".into()), ("B0X92Q".into(), "B0X9ZQ".into())],
            &[],
            &cancelled,
        ));
        assert_eq!(read.content, "B0X92Q\n\n| B0X92Q |");
        assert_eq!(read.tables[0].cells[0][0], "B0X92Q");
    }
}

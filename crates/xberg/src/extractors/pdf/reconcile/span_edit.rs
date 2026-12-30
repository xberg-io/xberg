//! Edits a recovery pass asks for in a read. The pass decides them without changing the read, and
//! they are applied in the order given, and each range indexes its surface at that point. ~keep

use crate::types::internal::{ElementKind, InternalDocument};
use crate::types::{BoundingBox, ExtractedDocument, OcrElement};
use std::ops::Range;

#[derive(Debug)]
pub(in crate::extractors::pdf) enum SpanEdit {
    /// Replace a byte range of the plain text.
    Text { range: Range<usize>, replacement: String },
    /// Replace a byte range of the text of one element of the document.
    ElementText {
        element: usize,
        range: Range<usize>,
        replacement: String,
    },
    /// Replace a range of the OCR elements of the read.
    WordRange {
        range: Range<usize>,
        replacement: Vec<OcrElement>,
    },
    /// Replace the OCR elements of the read.
    Words(Vec<OcrElement>),
    /// Replace the OCR elements the document carries.
    DocumentWords(Vec<OcrElement>),
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    AnnotateSourceSpan {
        element: usize,
        span: usize,
        annotation: OcrSourceAnnotation,
    },
    /// Remove one table of the document and turn the element that shows it into a paragraph.
    TableAsParagraph {
        table: usize,
        element: usize,
        text: String,
        bbox: BoundingBox,
    },
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[derive(Clone, Debug)]
pub(in crate::extractors::pdf) enum OcrSourceAnnotation {
    Gap(crate::types::internal::OcrGapInsertion),
    PanelOrder(crate::types::internal::OcrPanelOrder),
    Replacement {
        expected: String,
        replacement: String,
        count: usize,
    },
}

/// The parts of a read that edits can change. An edit for an absent part does nothing.
pub(in crate::extractors::pdf) struct ReadSurfaces<'a> {
    pub(in crate::extractors::pdf) text: &'a mut String,
    pub(in crate::extractors::pdf) words: Option<&'a mut Vec<OcrElement>>,
    pub(in crate::extractors::pdf) document: Option<&'a mut InternalDocument>,
}

impl<'a> ReadSurfaces<'a> {
    pub(in crate::extractors::pdf) fn of(read: &'a mut ExtractedDocument) -> Self {
        Self {
            text: &mut read.content,
            words: Some(&mut read.ocr_elements),
            document: read.ocr_internal_document.as_mut(),
        }
    }
}

/// `text` as the [`SpanEdit::Text`] edits among `edits` leave it.
pub(in crate::extractors::pdf) fn edited_text(text: &str, edits: &[SpanEdit]) -> String {
    let mut edited = text.to_owned();
    for edit in edits {
        if let SpanEdit::Text { range, replacement } = edit {
            edited.replace_range(range.clone(), replacement);
        }
    }
    edited
}

pub(in crate::extractors::pdf) fn apply(mut read: ReadSurfaces<'_>, edits: Vec<SpanEdit>) {
    for edit in edits {
        match edit {
            SpanEdit::Text { range, replacement } => read.text.replace_range(range, &replacement),
            SpanEdit::ElementText {
                element,
                range,
                replacement,
            } => {
                if let Some(document) = read.document.as_deref_mut() {
                    document.elements[element].text.replace_range(range, &replacement);
                }
            }
            SpanEdit::WordRange { range, replacement } => {
                if let Some(words) = read.words.as_deref_mut() {
                    drop(words.splice(range, replacement));
                }
            }
            SpanEdit::Words(words) => {
                if let Some(slot) = read.words.as_deref_mut() {
                    *slot = words;
                }
            }
            SpanEdit::DocumentWords(words) => {
                if let Some(document) = read.document.as_deref_mut() {
                    document.prebuilt_ocr_elements = Some(words);
                }
            }
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            SpanEdit::AnnotateSourceSpan {
                element,
                span,
                annotation,
            } => {
                if let Some(document) = read.document.as_deref_mut() {
                    let owner = &mut document.elements[element].ocr_source_spans[span];
                    match annotation {
                        OcrSourceAnnotation::Gap(insertion) => owner.insertion = Some(insertion),
                        OcrSourceAnnotation::PanelOrder(order) => owner.panel_order = Some(order),
                        OcrSourceAnnotation::Replacement {
                            expected,
                            replacement,
                            count,
                        } => {
                            owner.replacement = Some((expected, replacement, count));
                        }
                    }
                }
            }
            SpanEdit::TableAsParagraph {
                table,
                element,
                text,
                bbox,
            } => {
                if let Some(document) = read.document.as_deref_mut() {
                    table_as_paragraph(document, table, element, text, bbox);
                }
            }
        }
    }
}

fn table_as_paragraph(document: &mut InternalDocument, table: usize, element: usize, text: String, bbox: BoundingBox) {
    document.tables.remove(table);
    let node = &mut document.elements[element];
    node.kind = ElementKind::Paragraph;
    node.text = text;
    node.bbox = Some(bbox);
    for element in &mut document.elements {
        if let ElementKind::Table { table_index } = &mut element.kind
            && *table_index as usize > table
        {
            *table_index -= 1;
        }
    }
}

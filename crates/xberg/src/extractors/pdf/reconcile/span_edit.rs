//! Edits a recovery pass asks for in a read. The pass decides them without changing the read, and
//! they are applied in the order given, and each range indexes its surface at that point. ~keep

use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{BoundingBox, ExtractedDocument, OcrElement};
use std::ops::Range;

#[derive(Clone, Debug)]
pub(in crate::extractors::pdf) enum SpanEdit {
    /// Replace a byte range of the plain text.
    Text { range: Range<usize>, replacement: String },
    /// Replace a byte range of the text of one element of the document.
    ElementText {
        element: usize,
        range: Range<usize>,
        replacement: String,
    },
    /// Insert a structured element at its reading position.
    InsertElement {
        index: usize,
        element: Box<InternalElement>,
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

/// Edits to the paragraph and plain-text surfaces of a PDF OCR read.
#[derive(Clone, Debug)]
pub(in crate::extractors::pdf) enum ParagraphEdit {
    ReadText {
        paragraph: usize,
        range: Range<usize>,
        replacement: String,
    },
    ParagraphText {
        paragraph: usize,
        range: Range<usize>,
        replacement: String,
    },
    InsertSegment {
        paragraph: usize,
        line: usize,
        position: usize,
        segment: crate::pdf::hierarchy::SegmentData,
    },
    Recount {
        paragraph: usize,
    },
}

impl ParagraphEdit {
    pub(in crate::extractors::pdf) fn paragraph(&self) -> usize {
        match *self {
            Self::ReadText { paragraph, .. }
            | Self::ParagraphText { paragraph, .. }
            | Self::InsertSegment { paragraph, .. }
            | Self::Recount { paragraph } => paragraph,
        }
    }
}

/// Apply edits in order, with indices and byte ranges relative to each preceding edit.
pub(in crate::extractors::pdf) fn apply_paragraphs(
    paragraphs: &mut [crate::pdf::structure::types::PdfParagraph],
    read: &mut String,
    edits: Vec<ParagraphEdit>,
) {
    for edit in edits {
        apply_paragraph_edit(&mut paragraphs[edit.paragraph()], read, edit);
    }
}

/// Apply one edit to its already selected paragraph and the shared text.
pub(in crate::extractors::pdf) fn apply_paragraph_edit(
    owner: &mut crate::pdf::structure::types::PdfParagraph,
    read: &mut String,
    edit: ParagraphEdit,
) {
    match edit {
        ParagraphEdit::ReadText { range, replacement, .. } => read.replace_range(range, &replacement),
        ParagraphEdit::ParagraphText { range, replacement, .. } => {
            owner.text.replace_range(range, &replacement);
        }
        ParagraphEdit::InsertSegment {
            line,
            position,
            segment,
            ..
        } => {
            owner.lines[line].segments.insert(position, segment);
        }
        ParagraphEdit::Recount { .. } => {
            owner.word_count =
                crate::pdf::structure::types::PdfParagraph::compute_word_count(&owner.text, &owner.lines);
        }
    }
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
            SpanEdit::InsertElement { index, element } => {
                if let Some(document) = read.document.as_deref_mut() {
                    document.elements.insert(index, *element);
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

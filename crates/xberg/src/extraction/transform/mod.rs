//! Transformation utilities for converting extraction results into semantic elements.
//!
//! This module provides post-processing functions to transform raw extraction results
//! into element-based output format, suitable for downstream processing and analysis.
//! Key functionality includes:
//!
//! - Semantic element generation from text content
//! - List item detection with support for multiple formats
//! - PageBreak interleaving with reverse byte-order processing
//! - Safe bounds checking for text ranges

mod content;
mod elements;
mod types;

pub use types::{ListItemMetadata, ListType};

/// Re-exported for extractors that build an `InternalDocument` themselves and so never
/// reach this module's paragraph splitter — they still have to normalize line endings
/// before splitting on `"\n\n"`, and must use this exact algorithm to stay consistent
/// with the transform path (#227).
pub(crate) use elements::normalize_line_endings;

use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::{Element, ExtractedDocument};
use content::{
    add_page_break, format_table_as_text, process_content, process_hierarchy, process_images, process_tables,
};
#[cfg(test)]
use std::borrow::Cow;

/// Walk an `InternalDocument` in document reading order and convert to `Element`s.
///
/// This preserves the extractor's native element order, which is critical for formats
/// like DOCX that have no native page boundaries: per-page reconstruction reorders
/// elements by page, but the flat `InternalDocument.elements` list is always in
/// reading order as the extractor encountered the content.
///
/// Container markers (`ListStart`, `ListEnd`, `QuoteStart`, `QuoteEnd`, `GroupStart`,
/// `GroupEnd`) are structural bookkeeping and are skipped — they carry no text content.
///
/// # Arguments
///
/// * `doc` - The `InternalDocument` from the extractor, before per-page reconstruction
///
/// # Returns
///
/// A vector of `Element`s in the extractor's native reading order.
#[cfg_attr(alef, alef(skip))]
pub fn convert_internal_elements_to_elements(doc: &InternalDocument) -> Vec<Element> {
    let mut elements: Vec<Element> = Vec::with_capacity(doc.elements.len());

    for internal_elem in &doc.elements {
        if internal_elem.kind.is_container_start() || internal_elem.kind.is_container_end() {
            continue;
        }

        if let Some(element) = convert_internal_element(doc, internal_elem, elements.len()) {
            elements.push(element);
        }
    }

    elements
}

/// Convert a single non-container `InternalElement` to an `Element`, or `None` when it
/// carries no renderable text (see the empty-text skip in the original inline loop).
/// `element_index` is the position this element will occupy in the caller's output vector.
fn convert_internal_element(
    doc: &InternalDocument,
    internal_elem: &InternalElement,
    element_index: usize,
) -> Option<Element> {
    let page_number = internal_elem.page;
    let coordinates = internal_elem.bbox.map(|b| crate::types::BoundingBox {
        x0: b.x0,
        y0: b.y0,
        x1: b.x1,
        y1: b.y1,
    });

    let element_type = match internal_elem.kind {
        ElementKind::Title => crate::types::ElementType::Title,
        ElementKind::Heading { level: 1 } => crate::types::ElementType::Title,
        ElementKind::Heading { .. } => crate::types::ElementType::Heading,
        ElementKind::ListItem { .. } => crate::types::ElementType::ListItem,
        ElementKind::Table { .. } => crate::types::ElementType::Table,
        ElementKind::Image { .. } => crate::types::ElementType::Image,
        ElementKind::PageBreak => crate::types::ElementType::PageBreak,
        ElementKind::Code => crate::types::ElementType::CodeBlock,
        ElementKind::Formula => crate::types::ElementType::Formula,
        _ => crate::types::ElementType::NarrativeText,
    };

    let text = resolve_internal_element_text(doc, internal_elem);

    if text.trim().is_empty() && !matches!(internal_elem.kind, ElementKind::PageBreak) {
        return None;
    }

    // `ElementKind::Heading { level }` carries the depth that distinguishes `##`
    // from `######`, but that level lives on the enum discriminant, not in
    // `InternalElement::attributes` -- `push_heading`/`push_heading_in_current_container`
    // never write it there, so `public_attributes()` alone always omits it. Every other
    // heading-emitting path in this crate (`transform/content.rs`) already publishes the
    // level under the `heading_level` key as a decimal string, so match that key and
    // format here instead of leaving `elements` unable to tell heading depths apart
    // (xberg-io/xberg#1504). ~keep
    let mut additional = internal_elem.public_attributes().unwrap_or_default();
    if let ElementKind::Heading { level } = internal_elem.kind {
        additional.insert(
            crate::types::metadata_keys::HEADING_LEVEL.to_string(),
            level.to_string(),
        );
    }

    let element_id = elements::generate_element_id(&text, element_type, page_number, element_index);
    Some(Element {
        element_id,
        element_type,
        text,
        metadata: crate::types::ElementMetadata {
            page_number,
            filename: None,
            coordinates,
            element_index: Some(element_index),
            additional,
        },
    })
}

/// Render an `InternalElement`'s display text, resolving table/image indices against
/// `doc` when present and falling back to the element's own stored text otherwise.
fn resolve_internal_element_text(doc: &InternalDocument, internal_elem: &InternalElement) -> String {
    match internal_elem.kind {
        ElementKind::Table { table_index } => {
            if let Some(table) = doc.tables.get(table_index as usize) {
                format_table_as_text(table)
            } else {
                internal_elem.text.clone()
            }
        }
        ElementKind::Image { image_index } => {
            if let Some(img) = doc.images.get(image_index as usize) {
                format!(
                    "Image: {} ({}x{})",
                    img.format,
                    img.width.unwrap_or(0),
                    img.height.unwrap_or(0)
                )
            } else {
                internal_elem.text.clone()
            }
        }
        _ => internal_elem.text.clone(),
    }
}

/// Transform an extraction result into semantic elements.
///
/// This function takes a reference to an ExtractedDocument and generates
/// a vector of Element structs representing semantic blocks in the document.
/// It detects content sections, list items, page breaks, and other structural
/// elements to create an Unstructured-compatible element-based output.
///
/// Handles:
/// - PDF hierarchy → Title/Heading elements
/// - Multi-page documents with correct page numbers
/// - Table and Image extraction
/// - PageBreak interleaving
/// - Bounding box coordinates
/// - Paragraph detection for NarrativeText
///
/// When `result.internal_document` is `Some`, walks it directly in document reading
/// order instead of reassembling from `result.pages`. This preserves DOCX element
/// order, which is otherwise scrambled by per-page reconstruction.
///
/// # Arguments
///
/// * `result` - Reference to the ExtractedDocument to transform
///
/// # Returns
///
/// A vector of Elements with proper semantic types and metadata.
#[cfg_attr(alef, alef(skip))]
pub fn transform_extraction_result_to_elements(result: &ExtractedDocument) -> Vec<Element> {
    if let Some(ref doc) = result.internal_document {
        return convert_internal_elements_to_elements(doc);
    }

    let mut elements = Vec::new();

    if let Some(ref pages) = result.pages {
        for page in pages {
            process_page_into_elements(&mut elements, result, page, pages.len());
        }
    } else {
        process_flat_result_into_elements(&mut elements, result);
    }

    elements
}

/// Convert one `PageContent` (hierarchy, tables, images, body content, and the
/// trailing page break) into `elements`, mirroring the original per-page loop body.
fn process_page_into_elements(
    elements: &mut Vec<Element>,
    result: &ExtractedDocument,
    page: &crate::types::page::PageContent,
    total_pages: usize,
) {
    let page_number = page.page_number;
    let hierarchy_covered_body = if let Some(ref hierarchy) = page.hierarchy {
        process_hierarchy(elements, hierarchy, page_number)
    } else {
        false
    };

    process_tables(elements, &page.tables, page_number);

    let all_images = result.images.as_deref().unwrap_or(&[]);
    process_images(elements, &page.image_indices, all_images, page_number);

    if !hierarchy_covered_body {
        process_content(elements, &page.content, page_number);
    }

    if page_number < total_pages as u32 {
        add_page_break(elements, page_number, page_number + 1);
    }
}

/// Convert a paged-less `ExtractedDocument` (flat `content`/`tables`/`images`) into
/// `elements`, mirroring the original fallback branch used when `result.pages` is `None`.
fn process_flat_result_into_elements(elements: &mut Vec<Element>, result: &ExtractedDocument) {
    process_content(elements, &result.content, 1);

    for table in &result.tables {
        let table_text = format_table_as_text(table);
        let element_id =
            elements::generate_element_id(&table_text, crate::types::ElementType::Table, Some(1), elements.len());
        elements.push(Element {
            element_id,
            element_type: crate::types::ElementType::Table,
            text: table_text,
            metadata: crate::types::ElementMetadata {
                page_number: Some(1),
                filename: None,
                coordinates: None,
                element_index: Some(elements.len()),
                additional: std::collections::HashMap::new(),
            },
        });
    }

    if let Some(ref images) = result.images {
        for image in images {
            let image_text = format!(
                "Image: {} ({}x{})",
                image.format,
                image.width.unwrap_or(0),
                image.height.unwrap_or(0)
            );
            let page_num = image.page_number.unwrap_or(1);

            let element_id = elements::generate_element_id(
                &image_text,
                crate::types::ElementType::Image,
                Some(page_num),
                elements.len(),
            );
            elements.push(Element {
                element_id,
                element_type: crate::types::ElementType::Image,
                text: image_text,
                metadata: crate::types::ElementMetadata {
                    page_number: Some(page_num),
                    filename: None,
                    coordinates: None,
                    element_index: Some(elements.len()),
                    additional: {
                        let mut m = std::collections::HashMap::new();
                        m.insert("format".to_string(), image.format.to_string());
                        if let Some(width) = image.width {
                            m.insert("width".to_string(), width.to_string());
                        }
                        if let Some(height) = image.height {
                            m.insert("height".to_string(), height.to_string());
                        }
                        m
                    },
                },
            });
        }
    }
}

#[cfg(test)]
mod tests;

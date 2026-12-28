//! Puts the element boxes of OCR reads in the frame of the rest of the document.

use crate::types::PdfPageCoordinateFrame;
use crate::types::internal::{ElementKind, ElementSource, InternalDocument};

/// An OCR or VLM read places its element boxes from the lower-left corner of the MediaBox. Native
/// elements, tables and layout regions are in PDF user space, so the boxes move there. A table or image
/// element that holds its table's or image's own box is in user space already.
pub(super) fn move_ocr_boxes_to_user_space(doc: &mut InternalDocument, frames: &[PdfPageCoordinateFrame]) {
    let origins: ahash::AHashMap<u32, (f64, f64)> = frames
        .iter()
        .filter(|frame| frame.origin_x != 0.0 || frame.origin_y != 0.0)
        .map(|frame| {
            let origin = (f64::from(frame.origin_x), f64::from(frame.origin_y));
            (frame.page_number, origin)
        })
        .collect();
    translate_ocr_boxes(doc, &origins);
}

/// Adds each page's offset to the boxes of the elements that are not native, the table and image
/// elements that hold their asset's box excepted. The offsets negated move the boxes back.
pub(in crate::extractors::pdf) fn translate_ocr_boxes(
    doc: &mut InternalDocument,
    offsets: &ahash::AHashMap<u32, (f64, f64)>,
) {
    if offsets.is_empty() {
        return;
    }
    let InternalDocument {
        elements,
        tables,
        images,
        ..
    } = doc;
    for element in elements {
        if element.source == Some(ElementSource::Native) {
            continue;
        }
        let Some(&(dx, dy)) = element.page.and_then(|page| offsets.get(&page)) else {
            continue;
        };
        let asset_box = match element.kind {
            ElementKind::Table { table_index } => tables.get(table_index as usize).and_then(|table| table.bounding_box),
            ElementKind::Image { image_index } => images.get(image_index as usize).and_then(|image| image.bounding_box),
            _ => None,
        };
        if let Some(bbox) = element.bbox.as_mut()
            && asset_box != Some(*bbox)
        {
            bbox.x0 += dx;
            bbox.x1 += dx;
            bbox.y0 += dy;
            bbox.y1 += dy;
        }
    }
}

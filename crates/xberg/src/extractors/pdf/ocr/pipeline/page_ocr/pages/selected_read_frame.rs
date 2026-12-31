//! Restore the selected read to the render frame before placing its public boxes and tables.

#[cfg(ocr_native)]
use super::super::super::detached_table_pair;
#[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
use super::super::super::stored_scan_retry;
use super::super::super::{raw_workspace_geometry, undo_upright_raster_correction};
#[cfg(ocr_native)]
use super::super::document::page_read_dimensions;
use super::super::document::selected_backend_correction_degrees;
use super::super::half_turn;
#[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
use super::super::orientation_retry;
use crate::types::ExtractedDocument;

pub(super) struct Frame {
    pub(super) upright_correction: (u32, u32, u32),
    pub(super) render: (u32, u32),
    pub(super) has_pdf_raster: bool,
    #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) has_xobject_orientation: bool,
    #[cfg(ocr_native)]
    pub(super) may_normalize_detached_pair: bool,
}

/// Returns whether a detached table normalizer already placed the backend tables in render pixels.
pub(super) fn normalize(
    read: &mut ExtractedDocument,
    frame: Frame,
    page_turn: &mut u16,
    #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))] stored_scan: Option<
        &stored_scan_retry::StoredScan,
    >,
    #[cfg(ocr_native)] detached_pair: &mut bool,
) -> crate::Result<bool> {
    let (correction_degrees, upright_width, upright_height) = frame.upright_correction;
    let backend_correction = selected_backend_correction_degrees(read);
    #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
    let normalize_recovered_table =
        frame.has_xobject_orientation && !read.tables.is_empty() && backend_correction.is_some_and(|angle| angle != 0);
    if !undo_upright_raster_correction(read, correction_degrees, upright_width, upright_height) {
        return Ok(false);
    }

    *page_turn = half_turn::read_turn(correction_degrees, backend_correction);
    #[cfg(all(paddle_ocr, feature = "ocr", not(target_arch = "wasm32")))]
    if let Some(scan) = stored_scan {
        stored_scan_retry::place_in_render_frame(read, scan)?;
    }
    let normalized_raw = frame.has_pdf_raster
        && raw_workspace_geometry::normalize(read, frame.render, matches!(correction_degrees, 90 | 270));
    // The detached stage's owner will place raw tables using the render raster. ~keep
    #[cfg(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32")))]
    let tables_in_render = normalize_recovered_table
        && !normalized_raw
        && orientation_retry::scale_recovered_table_to_raster(read, frame.render);
    #[cfg(not(all(auto_rotate, feature = "ocr", not(target_arch = "wasm32"))))]
    let tables_in_render = {
        let _ = normalized_raw;
        false
    };
    #[cfg(ocr_native)]
    if frame.may_normalize_detached_pair
        && read.document.is_none()
        && read.formulas.is_empty()
        && read
            .ocr_internal_document
            .as_ref()
            .is_some_and(|doc| doc.ocr_text_claimed_by_tables && doc.elements.is_empty() && doc.tables.is_empty())
        && let Some(processed) = page_read_dimensions(read)
    {
        // The raw path rewrites the processed dimensions to render size. The certified
        // orientation path already rescales its tables but leaves the text frame alone. ~keep
        #[cfg(auto_rotate)]
        let processed = if normalize_recovered_table {
            frame.render
        } else {
            processed
        };
        *detached_pair = crate::types::tables::edit_tables(&mut read.tables, |tables| {
            detached_table_pair::normalize(tables, processed, frame.render)
        });
        return Ok(tables_in_render || *detached_pair);
    }
    Ok(tables_in_render)
}

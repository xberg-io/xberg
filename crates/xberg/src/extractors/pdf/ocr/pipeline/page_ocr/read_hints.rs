//! The per-page hints both read routes pass to the backend.

// Which bindings and imports a phase reads differs per build. ~keep
#![allow(unused_mut, unused_imports, unused_variables)]

use super::super::*;
use super::*;
/// What one page's raster and geometry say about how to read it.
pub(super) struct PageReadHints {
    pub(super) page_rotation_degrees: u32,
    pub(super) source_dpi: Option<f64>,
    pub(super) whole_page_raster: bool,
    pub(super) prefer_single_block: bool,
}

impl PageOcrContext<'_> {
    /// Derive the rotation, resolution and layout hints of one rendered page.
    pub(super) fn page_read_hints(&mut self, page_idx: &usize, width: &u32, height: &u32) -> PageReadHints {
        #[cfg(feature = "pdf")]
        let external_image_page_rotations: Option<&[u32]> = self
            .external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.rotations.as_slice());
        #[cfg(feature = "pdf")]
        let external_image_page_dimensions: Option<&[(f32, f32)]> = self
            .external_image_page_geometry
            .as_ref()
            .map(|geometry| geometry.dimensions_pt.as_slice());
        #[cfg(feature = "pdf")]
        let page_rotation_degrees = if self.page_rotation_override != 0 {
            self.page_rotation_override
        } else {
            self.lazy_pdf_render_state
                .as_ref()
                .and_then(|(_, _, rotations)| rotations.get(*page_idx))
                .or_else(|| external_image_page_rotations.as_ref().and_then(|r| r.get(*page_idx)))
                .copied()
                .unwrap_or(0)
        };
        #[cfg(not(feature = "pdf"))]
        let page_rotation_degrees: u32 = 0;
        // `lazy_pdf_render_state` marks the branch that rendered the pages itself (it is
        // only opened when `images.is_none()`, see its `let` above). Pre-rendered images
        // reach the same answer from the source document's MediaBox instead, and stay
        // hint-free when they are not a whole-page render of it (#1753).
        #[cfg(feature = "pdf")]
        let source_dpi = self
            .page_ocr_hints
            .as_ref()
            .and_then(|hints| hints.source_dpi)
            .or_else(|| {
                self.lazy_pdf_render_state
                    .as_ref()
                    .and_then(|(doc, _, _)| rendered_page_source_dpi(doc, *page_idx, *width))
                    .or_else(|| {
                        external_image_page_dimensions
                            .and_then(|dimensions| dimensions.get(*page_idx))
                            .and_then(|dimensions| pre_rendered_page_source_dpi(*dimensions, *width, *height))
                    })
            });
        #[cfg(not(feature = "pdf"))]
        let source_dpi: Option<f64> = None;
        #[cfg(feature = "pdf")]
        let whole_page_raster = self
            .page_ocr_hints
            .as_ref()
            .filter(|hints| hints.known_full_page_scan)
            .map_or_else(
                || {
                    whole_page_raster_for_ocr_page(
                        self.lazy_pdf_render_state.as_ref(),
                        &mut self.fallback_pdf_state,
                        self.content,
                        &self.page_reopen,
                        *page_idx,
                    )
                },
                |_| true,
            );
        #[cfg(not(feature = "pdf"))]
        let whole_page_raster = false;
        #[cfg(feature = "pdf")]
        let prefer_single_block = single_block_for_ocr_page(
            self.page_ocr_hints
                .as_ref()
                .and_then(|hints| hints.single_block_pages.as_deref()),
            self.page_index_offset + *page_idx + 1,
            self.lazy_pdf_render_state.as_ref(),
            &mut self.fallback_pdf_state,
            self.content,
            &self.page_reopen,
            *page_idx,
        );
        #[cfg(not(feature = "pdf"))]
        let prefer_single_block = false;
        PageReadHints {
            page_rotation_degrees,
            source_dpi,
            whole_page_raster,
            prefer_single_block,
        }
    }
}

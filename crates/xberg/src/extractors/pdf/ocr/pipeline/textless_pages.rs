//! What a run needs to know of the pages that it reads without their native glyphs, and of the text on them.

use super::super::rendering::PageBoxPt;
use super::{MergeGeometrySession, MixedOcrContext};
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
use super::{MixedOcrPageSelection, page_dimensions_pt};

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
impl MixedOcrPageSelection<'_> {
    /// Whether the native lines of a page read without its glyphs go back by position. A page kept for its
    /// native script has its own rule.
    pub(super) fn is_joined_by_place(&self, page: u32) -> bool {
        self.textless.contains(&page) && !self.native_script.contains(&page)
    }

    pub(super) fn joined_by_place(&self) -> Vec<u32> {
        let joined = |page: &u32| self.is_joined_by_place(*page);
        self.textless.iter().copied().filter(joined).collect()
    }
}

impl MixedOcrContext<'_> {
    /// The `layer` of a page without the hidden lines that a table of its read prints. The whole layer when a
    /// text of the page paints.
    pub(super) fn lines_no_table_prints<'t>(&self, page_number: u32, layer: &'t str) -> std::borrow::Cow<'t, str> {
        #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
        if let Some(document) = self.structured_ocr_pages.get(&page_number)
            && !document.tables.is_empty()
            && super::super::VisibleRasterProof::paints_no_text(
                &self.render_doc,
                page_number.saturating_sub(1) as usize,
            )
        {
            let mut printed = super::super::hidden_layer::printed_by_a_cell(&document.tables);
            let lines: Vec<&str> = layer.lines().filter(|line| !printed(line)).collect();
            return lines.join("\n").into();
        }
        #[cfg(not(all(feature = "ocr", not(target_arch = "wasm32"))))]
        let _ = page_number;
        layer.into()
    }

    /// The factors from the raster pixels of this page's paragraphs to page points.
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) fn ocr_scale(&self, page_number: u32) -> Option<(f32, f32)> {
        let Some(&(width_px, height_px)) = self.ocr_raster_by_page.get(&page_number) else {
            return Some((1.0, 1.0));
        };
        let (width_pt, height_pt) = page_dimensions_pt(&self.render_doc, page_number.saturating_sub(1) as usize);
        (width_px > 0 && height_px > 0).then(|| (width_pt / width_px as f32, height_pt / height_px as f32))
    }
}

impl MergeGeometrySession<'_> {
    /// The MediaBox of a page and its `/Rotate`, when the document is open.
    pub(super) fn page_box(&self, page_number: u32) -> Option<(PageBoxPt, i32)> {
        let doc = &self.document.as_ref()?.as_ref()?.doc;
        let index = (page_number as usize).checked_sub(1)?;
        Some((PageBoxPt::from_pdf(doc, index), doc.get_page_rotation(index).ok()?))
    }
}

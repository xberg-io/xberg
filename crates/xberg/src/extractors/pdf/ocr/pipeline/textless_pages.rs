//! What a run needs to know of the pages that it reads without their native glyphs, and of the text on them.

use super::super::rendering::PageBoxPt;
use super::{MergeGeometrySession, MixedOcrContext};
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
use super::{MixedOcrPageSelection, page_dimensions_pt};
use crate::pdf::structure::types::{LayoutHintClass, PdfParagraph};
use crate::types::document_structure::ContentLayer;
use crate::types::internal::InternalDocument;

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

/// The structure pass moves a line that repeats in the margins of three pages to the header or footer layer. Its
/// check for lost text counts that layer, but Markdown and Plain do not print it.
pub(super) fn margins_to_body(page: &mut InternalDocument) {
    for element in &mut page.elements {
        if matches!(element.layer, ContentLayer::Header | ContentLayer::Footer) {
            element.layer = ContentLayer::Body;
        }
    }
}

impl MixedOcrContext<'_> {
    /// Whether only the measure of uncovered marks adds the page at `index`. Without its read, such a page prints
    /// its text layer, and no line of it counts as repeated or as a header or a footer.
    fn is_added(&self, index: usize) -> bool {
        let work = self.config.runtime.added_page_work.as_deref();
        work.is_some_and(|work| work.limits(index))
    }

    /// Takes the paragraphs of the added pages, by page index.
    pub(super) fn take_added_pages(&self, pages: &mut [Vec<PdfParagraph>]) -> Vec<(usize, Vec<PdfParagraph>)> {
        let added = pages.iter_mut().enumerate().filter(|(index, _)| self.is_added(*index));
        added.map(|(index, page)| (index, std::mem::take(page))).collect()
    }

    /// Makes each paragraph of an added page that the layout model marks as a header or a footer body text.
    pub(super) fn unmark_margins_of_added_pages(&mut self) {
        let mut pages = std::mem::take(&mut self.ocr_page_paragraphs);
        let added = pages
            .iter_mut()
            .filter(|(page, _)| self.is_added(page.saturating_sub(1) as usize));
        for paragraph in added.flat_map(|(_, paragraphs)| paragraphs) {
            if let Some(LayoutHintClass::PageHeader | LayoutHintClass::PageFooter) = paragraph.layout_class {
                paragraph.layout_class = None;
                paragraph.is_page_furniture = false;
            }
        }
        self.ocr_page_paragraphs = pages;
    }

    /// Moves the headers and the footers that the structure pass finds on an added page back to its body.
    pub(super) fn keep_margins_of_added_pages(&self, pages: &mut ahash::AHashMap<u32, InternalDocument>) {
        let added = pages
            .iter_mut()
            .filter(|(page, _)| self.is_added(page.saturating_sub(1) as usize));
        added.for_each(|(_, page)| margins_to_body(page));
    }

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

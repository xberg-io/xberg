//! Per-call facts the extraction routes record about the raster a backend is about to read.

/// What an extraction route knows about one OCR call: facts about that raster, not caller settings.
///
/// Never serialized with [`OcrConfig`](super::OcrConfig), so nothing a config file or request body
/// says can set it. A backend that is not built in receives `source_dpi`,
/// `page_rotation_degrees` and `page_number` in
/// [`OcrConfig::backend_options`](super::OcrConfig::backend_options) as well.
///
/// An in-memory key over an `OcrConfig` must hash this value beside the serialized config.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
#[cfg_attr(alef, alef(skip))]
pub struct OcrCallContext {
    /// True resolution of the raster. Takes precedence over a caller's `source_dpi` option.
    pub(crate) source_dpi: Option<f64>,
    /// The PDF page's `/Rotate` value.
    pub(crate) page_rotation_degrees: Option<u32>,
    /// 1-indexed document page, set only past the first page.
    pub(crate) page_number: Option<u32>,
    /// The page is one full-page raster, so Tesseract's default preprocessing applies however
    /// dark the raster is.
    pub(crate) known_full_page_scan: bool,
    /// Tesseract may read a poor page a second time in automatic page segmentation.
    pub(crate) automatic_segmentation_retry: bool,
    /// The route maps boxes back to a page it cannot level, so the shared preprocessing `deskew`
    /// does not apply to a backend that reads the raster directly.
    pub(crate) page_frame_fixed: bool,
}

#[cfg_attr(alef, alef(skip))]
impl OcrCallContext {
    /// The resolution the route recorded, without the caller's `source_dpi` option.
    #[must_use]
    pub fn source_dpi(&self) -> Option<f64> {
        self.source_dpi
    }

    /// Whether the route classified the raster as a full-page scan.
    #[must_use]
    pub fn known_full_page_scan(&self) -> bool {
        self.known_full_page_scan
    }
}

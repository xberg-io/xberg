//! The page content handed between the phases of PDF extraction.

/// What the native engine read from a document.
pub(crate) struct NativeExtraction {
    pub(crate) metadata: crate::pdf::metadata::PdfExtractionMetadata,
    pub(crate) text: String,
    pub(crate) tables: Vec<crate::types::Table>,
    pub(crate) page_contents: Option<Vec<crate::types::PageContent>>,
    pub(crate) boundaries: Option<Vec<crate::types::PageBoundary>>,
    pub(crate) document: Option<crate::types::internal::InternalDocument>,
    #[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
    pub(crate) footer_folios: Vec<crate::pdf::structure::pipeline::NativeFooterFolio>,
    pub(crate) annotation_text_fallback: Option<super::extraction::AnnotationTextFallback>,
    pub(crate) annotations: Option<Vec<crate::types::PdfAnnotation>>,
    pub(crate) images: Option<Vec<crate::types::ExtractedImage>>,
    pub(crate) form_fields: Vec<crate::types::PdfFormField>,
    pub(crate) warnings: Vec<crate::types::ProcessingWarning>,
    pub(crate) page_labels: Option<Vec<String>>,
    pub(crate) coordinate_frames: Vec<crate::types::PdfPageCoordinateFrame>,
    #[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
    pub(crate) outlined_ocr_pages: super::extraction::OutlinedPages,
    pub(crate) hidden_form_fields: std::collections::HashSet<usize>,
}

/// What the layout pass over the Markdown rasters leaves for the steps after the native read.
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
pub(crate) struct MarkdownLayout {
    #[cfg(feature = "layout-detection")]
    pub(crate) images: Option<Vec<std::sync::Arc<image::RgbImage>>>,
    #[cfg(feature = "layout-detection")]
    pub(crate) hints: Option<Vec<Vec<crate::pdf::structure::types::LayoutHint>>>,
    #[cfg(feature = "layout-detection")]
    pub(crate) acceleration_override: Option<crate::core::config::acceleration::AccelerationConfig>,
    #[cfg(feature = "layout-detection")]
    pub(crate) detections: Option<Vec<crate::layout::DetectionResult>>,
    #[cfg(feature = "layout-detection")]
    pub(crate) gate_decisions: Option<Vec<crate::pdf::layout_gate::PageGateDecision>>,
    #[cfg(feature = "layout-detection")]
    pub(crate) warning: Option<crate::types::ProcessingWarning>,
    #[cfg(feature = "layout-detection")]
    pub(crate) glyph_drop_warnings: Vec<crate::types::ProcessingWarning>,
    #[cfg(feature = "layout-detection")]
    pub(crate) rendered_pages: Vec<bool>,
    /// Positions of the pages whose raster omitted an image that exceeded the image budget.
    #[cfg(feature = "layout-detection")]
    pub(crate) degraded_pages: Vec<usize>,
    /// The inputs kept back for the native readers when OCR may not reuse them. Only formula
    /// recognition and VLM regions read the rasters on the native path. ~keep
    #[cfg(all(
        feature = "layout-detection",
        feature = "ocr-pipeline",
        any(feature = "formula-recognition", feature = "liter-llm")
    ))]
    pub(super) native_only: Option<super::native_routing::NativeOnlyLayoutInputs>,
}

/// What an OCR read of a whole document produced.
#[cfg(feature = "ocr-pipeline")]
pub(crate) struct WholePageOcr {
    pub(crate) text: String,
    pub(crate) tables: Vec<crate::types::Table>,
    pub(crate) elements: Vec<crate::types::OcrElement>,
    pub(crate) document: Option<crate::types::internal::InternalDocument>,
    pub(crate) llm_usage: Vec<crate::types::LlmUsage>,
    pub(crate) page_texts: Vec<String>,
    pub(crate) page_rasters: Option<Vec<crate::types::ExtractedImage>>,
    pub(crate) formulas: Vec<crate::types::Formula>,
    pub(crate) preprocessing_by_page: ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    pub(crate) confidence_by_page: ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    pub(crate) layout_gate_audit: super::OcrLayoutGateDecisions,
    pub(crate) layout_warning: Option<crate::types::ProcessingWarning>,
    pub(crate) layout_render_warnings: Vec<crate::types::ProcessingWarning>,
    pub(crate) discard: WholeReadDiscard,
}

/// Intentional noise discards owned by the selected whole-document read.
#[cfg(feature = "ocr-pipeline")]
#[derive(Debug, Default)]
pub(crate) struct WholeReadDiscard {
    pub(crate) pages: Vec<u32>,
    /// The one-page automatic read proved the native line is visibly painted.
    pub(crate) visible_native_page: bool,
}

/// The native text of a document with the OCR reads of its selected pages applied.
#[cfg(pdf_ocr)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct MixedOcrPages {
    pub(crate) text: String,
    /// The accepted OCR text of each replaced page, by 1-indexed page number.
    pub(crate) results_map: ahash::AHashMap<u32, String>,
    pub(crate) structured_pages: ahash::AHashMap<u32, crate::types::internal::InternalDocument>,
    pub(crate) llm_usage: Vec<crate::types::LlmUsage>,
    pub(crate) page_rasters: Option<Vec<crate::types::ExtractedImage>>,
    pub(crate) formulas: Vec<crate::types::Formula>,
    pub(crate) preprocessing_by_page: ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    pub(crate) confidence_by_page: ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    pub(crate) warnings: Vec<crate::types::ProcessingWarning>,
    pub(crate) page_failures: Vec<crate::types::OcrPageFailure>,
}

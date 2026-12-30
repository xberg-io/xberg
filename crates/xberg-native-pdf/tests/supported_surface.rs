//! The supported public API. Removing or renaming any item named here stops this file compiling.
//!
//! The first block is every root re-export; the second holds one item of each facade module.

#![allow(unused_imports)]

use xberg_native_pdf::{
    Annotation, AnnotationBorderStyle, AnnotationColor, AnnotationFlags, AnnotationSubtype, BorderEffect,
    BorderEffectStyle, BorderStyleType, CaretSymbol, ColumnMode, Destination, DocumentType, Error, ExtractedImageRef,
    ExtractionProfile, FileAttachmentIcon, FreeTextIntent, HighlightMode, ImageFormat, LOG_TARGET_ROOT,
    LOST_SYMBOL_GLYPH_MARKER, LineEndingStyle, LinkAction, LinkDestination, MeasureDictionary, NAME, OutlineItem,
    PageRotation, PageText, PageViewport, PdfDocument, PdfFilter, PdfImageHandle, PolygonAnnotation, QuadPoint,
    ReadingOrder, RegionRole, ReplyType, ResourceLimits, Result, SoftMaskedImage, StampType, StructuredPage,
    StructuredRegion, TextAlignment, TextAnnotationIcon, TextMarkupType, VERSION, WidgetFieldType, XYCutStrategy,
    clear_cmap_cache, clear_global_font_cache, cmap_cache_size, global_font_cache_stats, is_lost_glyph_marker,
    quad_points, set_global_font_cache_capacity,
};

use xberg_native_pdf::{
    content::Operator,
    diagnostics::{RenderDiagnostic, RenderDiagnosticKind, collect},
    document::parse_header,
    elements::ContentElement,
    error::Error as FacadeError,
    extractors::TextExtractor,
    fonts::FontInfo,
    geometry::Rect,
    layout::TextSpan,
    limits::ResourceLimits as Limits,
    object::Object,
    optional_content::ExcludedLayers,
    pipeline::TextPipeline,
    rendering::RenderOptions,
    structure::StructureConverter,
    text::HyphenationHandler,
    xfa::XfaParser,
};

#[test]
fn document_results_use_root_facade_types() {
    let _: fn(&PdfDocument, usize) -> Result<Vec<Annotation>> = PdfDocument::get_annotations;
    let _: fn(&PdfDocument) -> Result<Option<Vec<OutlineItem>>> = PdfDocument::get_outline;
    let _: fn(&PdfDocument, usize) -> Result<StructuredPage> = PdfDocument::extract_structured;
}

#[test]
fn default_form_depth_is_sixteen() {
    assert_eq!(ResourceLimits::default().max_form_depth, 16);
}

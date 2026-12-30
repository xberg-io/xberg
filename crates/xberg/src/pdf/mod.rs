//! Pure-Rust PDF document processing via the `native` backend.
//!
//! Used internally by the PDF extractor plugin. Requires the `pdf` feature.
//!
//! # Features
//!
//! - **Text extraction**: Extract text content from PDFs using `xberg_native_pdf`
//! - **Metadata extraction**: Parse PDF metadata (title, author, creation date, etc.)
//! - **Image extraction**: Extract embedded images from PDF pages
//! - **Error handling**: Comprehensive PDF-specific error types
/// PDF bookmark (outline/table-of-contents) extraction.
pub(crate) mod bookmarks;
#[cfg(feature = "pdf")]
/// Embedded file extraction from PDF portfolios and attachments.
pub mod embedded_files;
#[cfg(feature = "pdf")]
/// PDF-specific error types.
pub mod error;
#[cfg(feature = "pdf")]
/// Document hierarchy reconstruction from PDF structure trees.
pub mod hierarchy;
#[cfg(feature = "layout-detection")]
/// Per-page pre-screen for adaptive layout detection.
pub(crate) mod layout_gate;
#[cfg(feature = "pdf")]
/// PDF metadata types: document info dictionary and page structure.
pub mod metadata;
pub(crate) mod native;
pub(crate) mod object_graph;
#[cfg(feature = "layout-detection")]
/// Layout-guided PDF reading order.
pub(crate) mod reading_order;
#[cfg(feature = "pdf")]
/// PDF page rendering to raster images.
pub mod render;
/// Rotation-aware text-run assembly, independent of layout inference.
pub(crate) mod rotation;
/// Drawn ruling-line detection shared by the layout gate and the table gate.
pub(crate) mod rules;
/// Scanned-page detection.
pub(crate) mod scan_detect;
/// PDF logical structure extraction (tagged PDF support).
pub(crate) mod structure;
pub(crate) mod table_normalize;
/// Table reconstruction from PDF text-layer word positions.
pub(crate) mod table_reconstruct;
pub(crate) mod text;
pub(crate) mod xref_revisions;

#[cfg(feature = "pdf")]
pub use crate::core::config::HierarchyConfig;
#[cfg(feature = "pdf")]
pub use error::PdfError;
#[cfg(feature = "pdf")]
pub use render::{
    BoundedPdfRenderSession, PdfPageRenderLimits, PdfRenderSession, PdfRenderSessionLimits,
    render_pdf_page_to_png_with_limits,
};

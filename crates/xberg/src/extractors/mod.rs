//! Built-in document extractors.
//!
//! This module contains the default extractors that ship with Xberg.
//! All extractors implement the `DocumentExtractor` plugin trait.

use crate::Result;
#[cfg(any(feature = "email", feature = "html", feature = "xml",))]
use crate::core::config::ExtractionConfig;
#[cfg(test)]
use crate::plugins::registry::get_document_extractor_registry;
use crate::plugins::set::{PluginSet, default_plugin_set};

#[cfg(any(feature = "email", feature = "html", feature = "xml",))]
use crate::types::internal::InternalDocument;
use std::sync::Arc;

/// Trait for extractors that share a blocking parser implementation.
///
/// This trait defines a synchronous extraction interface for formats whose async
/// extractor can delegate to a local blocking parser.
///
/// # Implementation
///
/// Extractors can implement this trait in addition to
/// `InternalDocumentExtractor` when their parser does not need an async runtime.
///
/// # MIME Type Validation
///
/// The `mime_type` parameter is guaranteed to be already validated.
///
/// # Example
///
/// ```rust,ignore
/// impl SyncExtractor for PlainTextExtractor {
///     fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
///         let text = String::from_utf8_lossy(content).to_string();
///         Ok(InternalDocument::from_text(text, mime_type))
///     }
/// }
/// ```
#[cfg(any(feature = "email", feature = "html", feature = "xml",))]
pub(crate) trait SyncExtractor {
    /// Extract content from a byte array synchronously.
    ///
    /// This method performs extraction without requiring an async runtime.
    ///
    /// # Arguments
    ///
    /// * `content` - Raw document bytes
    /// * `mime_type` - MIME type of the document (already validated)
    /// * `config` - Extraction configuration
    ///
    /// # Returns
    ///
    /// An `InternalDocument` containing the extracted elements, metadata, and tables.
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument>;
}

#[cfg(feature = "tree-sitter")]
pub mod code;

pub mod asciidoc;
mod ass;
pub mod csv;
pub mod ical_vcard;
pub mod srt;
pub mod structured;
pub mod text;
pub mod vtt;

pub mod djot_format;
pub mod frontmatter_utils;

pub(crate) mod markdown_utils;

/// Security utilities for document extractors.
pub mod security {
    #[cfg(any(
        feature = "archives",
        feature = "hwpx",
        feature = "iwork",
        feature = "office",
        feature = "excel",
        feature = "excel-wasm"
    ))]
    pub use crate::security::ZipBombValidator;
    pub use crate::security::{ArchiveBudget, SecurityError, SecurityLimits, VlmEscalationBudget};
}
#[cfg(test)]
mod security_tests;

#[cfg(all(test, feature = "office"))]
mod docx_pin_tests;

#[cfg(all(test, feature = "office", feature = "tokio-runtime", not(target_arch = "wasm32")))]
mod office_path_pin_tests;

#[cfg(feature = "sqlite")]
pub mod sqlite;

#[cfg(feature = "parquet")]
pub mod parquet;

#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub mod image;

#[cfg(feature = "qr-codes")]
pub mod qr;

#[cfg(feature = "archives")]
pub mod archive;

#[cfg(feature = "transcription")]
pub mod transcription;

#[cfg(feature = "email")]
pub mod email;

#[cfg(feature = "email")]
mod mbox;
#[cfg(feature = "email")]
pub mod pst;

#[cfg(all(feature = "email", feature = "html"))]
pub mod mhtml;

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
pub mod excel;

#[cfg(feature = "hwp")]
pub mod hwp;

#[cfg(feature = "hwpx")]
pub mod hwpx;

#[cfg(feature = "wordperfect")]
pub mod wordperfect;

#[cfg(feature = "iwork")]
pub mod iwork;

#[cfg(feature = "html")]
pub mod html;

#[cfg(feature = "office")]
pub mod bibtex;

#[cfg(feature = "office")]
pub mod citation;

#[cfg(feature = "office")]
pub mod doc;

#[cfg(feature = "office")]
pub(crate) mod publisher;

#[cfg(feature = "office")]
pub(crate) mod works;

#[cfg(feature = "office")]
pub mod dbf;

#[cfg(feature = "office")]
pub mod shapefile;

#[cfg(feature = "office")]
pub mod dxf;

#[cfg(feature = "office")]
pub mod ifc;

#[cfg(feature = "office")]
pub mod iges;

#[cfg(feature = "office")]
mod onenote;

#[cfg(feature = "office")]
pub mod docx;

#[cfg(feature = "office")]
pub mod epub;

#[cfg(feature = "office")]
pub mod fictionbook;

pub mod doctags;

pub mod markdown;
pub(crate) mod myst;

#[cfg(feature = "mdx")]
pub mod mdx;

#[cfg(feature = "office")]
pub mod rst;

#[cfg(feature = "office")]
pub mod latex;

#[cfg(feature = "notebook")]
pub mod jupyter;

#[cfg(feature = "office")]
pub mod orgmode;

#[cfg(feature = "office")]
pub mod odp;

#[cfg(feature = "office")]
pub mod odt;

#[cfg(feature = "office")]
pub mod opml;

#[cfg(feature = "office")]
pub mod typst;

#[cfg(feature = "xml")]
pub mod jats;

#[cfg(feature = "pdf")]
pub mod pdf;

#[cfg(feature = "office")]
pub mod ppt;

#[cfg(feature = "office")]
pub mod pptx;

#[cfg(feature = "office")]
pub(crate) mod xps;

#[cfg(feature = "office")]
pub mod rtf;

#[cfg(feature = "xml")]
pub mod xml;

#[cfg(feature = "xml")]
pub mod docbook;

#[cfg(feature = "xml")]
pub mod gpx;

#[cfg(feature = "xml")]
pub mod gml;

#[cfg(all(feature = "xml", feature = "archives"))]
pub mod kmz;

#[cfg(feature = "tree-sitter")]
pub use code::CodeExtractor;

pub use asciidoc::AsciiDocExtractor;
pub use csv::CsvExtractor;
pub use doctags::DocTagsExtractor;
pub use ical_vcard::IcalVcardExtractor;
pub use markdown::MarkdownExtractor;
pub use srt::SrtExtractor;
pub use structured::StructuredExtractor;
pub use text::PlainTextExtractor;
pub use vtt::WebVttExtractor;

#[cfg(feature = "parquet")]
pub use parquet::ParquetExtractor;
#[cfg(feature = "sqlite")]
pub use sqlite::SqliteExtractor;

#[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
pub use image::ImageExtractor;

#[cfg(feature = "archives")]
pub use archive::{GzipExtractor, SevenZExtractor, TarExtractor, ZipExtractor};

#[cfg(feature = "email")]
pub use email::EmailExtractor;
#[cfg(all(feature = "email", feature = "ocr", not(target_arch = "wasm32")))]
pub(crate) use mbox::MboxExtractor;

#[cfg(feature = "email")]
pub use pst::PstExtractor;

#[cfg(all(feature = "email", feature = "html"))]
pub use mhtml::MhtmlExtractor;

#[cfg(any(feature = "excel", feature = "excel-wasm"))]
pub use excel::ExcelExtractor;

#[cfg(feature = "hwp")]
pub use hwp::HwpExtractor;

#[cfg(feature = "hwpx")]
pub use hwpx::HwpxExtractor;

#[cfg(feature = "wordperfect")]
pub use wordperfect::WordPerfectExtractor;

#[cfg(feature = "iwork")]
pub use iwork::{keynote::KeynoteExtractor, numbers::NumbersExtractor, pages::PagesExtractor};

#[cfg(feature = "html")]
pub use html::HtmlExtractor;

#[cfg(feature = "office")]
pub use bibtex::BibtexExtractor;

#[cfg(feature = "office")]
pub use citation::CitationExtractor;

#[cfg(feature = "office")]
pub use dbf::DbfExtractor;

#[cfg(feature = "office")]
pub use shapefile::{ShapefileBundleExtractor, ShpExtractor};

#[cfg(feature = "office")]
pub use dxf::DxfExtractor;

#[cfg(feature = "office")]
pub use ifc::IfcExtractor;

#[cfg(feature = "office")]
pub use iges::IgesExtractor;

#[cfg(feature = "office")]
pub use doc::DocExtractor;

#[cfg(feature = "office")]
pub use docx::DocxExtractor;

#[cfg(feature = "office")]
pub use epub::EpubExtractor;

#[cfg(feature = "office")]
pub use fictionbook::FictionBookExtractor;

pub use djot_format::DjotExtractor;

#[cfg(feature = "mdx")]
pub use mdx::MdxExtractor;

#[cfg(feature = "office")]
pub use rst::RstExtractor;

#[cfg(feature = "office")]
pub use latex::LatexExtractor;

#[cfg(feature = "notebook")]
pub use jupyter::JupyterExtractor;

#[cfg(feature = "office")]
pub use orgmode::OrgModeExtractor;

#[cfg(feature = "office")]
pub use odp::OdpExtractor;
#[cfg(feature = "office")]
pub use odt::OdtExtractor;

#[cfg(feature = "xml")]
pub use jats::JatsExtractor;

#[cfg(feature = "office")]
pub use opml::OpmlExtractor;

#[cfg(feature = "office")]
pub use typst::TypstExtractor;

#[cfg(feature = "pdf")]
pub use pdf::PdfExtractor;

#[cfg(feature = "office")]
pub use ppt::PptExtractor;

#[cfg(feature = "office")]
pub use pptx::PptxExtractor;

#[cfg(feature = "office")]
pub use rtf::RtfExtractor;

#[cfg(feature = "xml")]
pub use xml::XmlExtractor;

#[cfg(feature = "xml")]
pub use docbook::DocbookExtractor;

#[cfg(feature = "xml")]
pub use gpx::GpxExtractor;

#[cfg(feature = "xml")]
pub use gml::GmlExtractor;

#[cfg(all(feature = "xml", feature = "archives"))]
pub use kmz::KmzExtractor;

#[cfg(feature = "transcription")]
pub use transcription::TranscriptionExtractor;

/// Ensure built-in extractors are registered.
///
/// This function is called automatically on first extraction operation.
/// It's safe to call multiple times - registration only happens once,
/// unless the registry was cleared, in which case extractors are re-registered.
///
/// Public so a caller that wants to *inspect* the registry — rather than extract —
/// can populate it directly. Without this the only way to trigger registration is to
/// run a real extraction, which `xberg formats` would otherwise have to fake (#233).
pub fn ensure_initialized() -> Result<()> {
    ensure_initialized_in(default_plugin_set())
}

/// [`ensure_initialized`] for the extractors of `set`.
pub(crate) fn ensure_initialized_in(set: &PluginSet) -> Result<()> {
    seed_once(set)?;

    let registry = set.extractors();
    let registry_guard = registry.read();

    if registry_guard.list().is_empty() {
        drop(registry_guard);
        register_built_ins(&mut registry.write())?;
    }

    Ok(())
}

/// Load the built-in extractors once, without refilling a registry the caller emptied.
///
/// For registry changes, where [`ensure_initialized`] would undo an earlier clear.
pub(crate) fn ensure_seeded() -> Result<()> {
    seed_once(default_plugin_set())
}

/// Seed the built-in extractors into `set` on its first use. A failed seeding leaves the cell
/// empty, so the next call retries.
pub(crate) fn seed_once(set: &PluginSet) -> Result<()> {
    set.extractors_initialized
        .get_or_try_init(|| register_built_ins(&mut set.extractors().write()))?;
    Ok(())
}

/// Register all built-in extractors with the global registry.
///
/// An extractor the caller registered first stays: a built-in with the same name is skipped,
/// and a built-in does not take a (MIME type, priority) slot the caller's extractor holds.
#[cfg(test)]
pub(crate) fn register_default_extractors() -> Result<()> {
    let registry = get_document_extractor_registry();
    let mut registry = registry.write();
    register_built_ins(&mut registry)
}

/// Seed every built-in extractor of this build into `registry`.
pub(crate) fn register_built_ins(registry: &mut crate::plugins::registry::DocumentExtractorRegistry) -> Result<()> {
    register_baseline_extractors(registry)?;

    #[cfg(feature = "sqlite")]
    registry.register_internal_if_absent(Arc::new(SqliteExtractor::new()))?;

    #[cfg(feature = "parquet")]
    registry.register_internal_if_absent(Arc::new(ParquetExtractor::new()))?;

    #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
    registry.register_internal_if_absent(Arc::new(ImageExtractor::new()))?;

    #[cfg(feature = "xml")]
    {
        registry.register_internal_if_absent(Arc::new(XmlExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(JatsExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(DocbookExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(GpxExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(GmlExtractor::new()))?;
    }

    #[cfg(all(feature = "xml", feature = "archives"))]
    registry.register_internal_if_absent(Arc::new(KmzExtractor::new()))?;

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    registry.register_internal_with_layout_pages_if_absent(Arc::new(PdfExtractor::new()))?;
    #[cfg(all(feature = "pdf", not(feature = "layout-detection")))]
    registry.register_internal_if_absent(Arc::new(PdfExtractor::new()))?;

    #[cfg(any(feature = "excel", feature = "excel-wasm"))]
    registry.register_internal_if_absent(Arc::new(ExcelExtractor::new()))?;

    registry.register_internal_if_absent(Arc::new(DjotExtractor::new()))?;

    #[cfg(feature = "notebook")]
    registry.register_internal_if_absent(Arc::new(JupyterExtractor::new()))?;

    #[cfg(feature = "office")]
    register_office_extractors(registry)?;

    #[cfg(any(feature = "hwp", feature = "hwpx", feature = "wordperfect", feature = "iwork"))]
    register_container_format_extractors(registry)?;

    #[cfg(feature = "mdx")]
    registry.register_internal_if_absent(Arc::new(MdxExtractor::new()))?;

    #[cfg(feature = "email")]
    {
        registry.register_internal_if_absent(Arc::new(EmailExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(PstExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(mbox::MboxExtractor))?;
    }

    #[cfg(feature = "html")]
    registry.register_internal_if_absent(Arc::new(HtmlExtractor::new()))?;

    #[cfg(all(feature = "email", feature = "html"))]
    registry.register_internal_if_absent(Arc::new(MhtmlExtractor::new()))?;

    #[cfg(feature = "tree-sitter")]
    registry.register_internal_if_absent(Arc::new(CodeExtractor::new()))?;

    #[cfg(feature = "archives")]
    {
        registry.register_internal_if_absent(Arc::new(ZipExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(TarExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(SevenZExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(GzipExtractor::new()))?;
    }

    #[cfg(feature = "transcription")]
    registry.register_internal_if_absent(Arc::new(TranscriptionExtractor))?;

    Ok(())
}

/// Register the always-on extractors that ship regardless of feature flags.
fn register_baseline_extractors(registry: &mut crate::plugins::registry::DocumentExtractorRegistry) -> Result<()> {
    registry.register_internal_if_absent(Arc::new(PlainTextExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(AsciiDocExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(WebVttExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(SrtExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(ass::AssExtractor))?;
    registry.register_internal_if_absent(Arc::new(IcalVcardExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(MarkdownExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(StructuredExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(CsvExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(DocTagsExtractor::new()))?;
    Ok(())
}

#[cfg(feature = "office")]
fn register_office_extractors(registry: &mut crate::plugins::registry::DocumentExtractorRegistry) -> Result<()> {
    registry.register_internal_if_absent(Arc::new(BibtexExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(CitationExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(EpubExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(FictionBookExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(RtfExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(RstExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(LatexExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(OrgModeExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(OpmlExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(TypstExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(DocExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(publisher::PublisherExtractor))?;
    registry.register_internal_if_absent(Arc::new(works::WorksExtractor))?;
    registry.register_internal_if_absent(Arc::new(DocxExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(PptExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(PptxExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(xps::XpsExtractor))?;
    registry.register_internal_if_absent(Arc::new(OdtExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(OdpExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(DbfExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(ShpExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(ShapefileBundleExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(DxfExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(IfcExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(IgesExtractor::new()))?;
    registry.register_internal_if_absent(Arc::new(onenote::OneNoteExtractor))?;
    Ok(())
}

#[cfg(any(feature = "hwp", feature = "hwpx", feature = "wordperfect", feature = "iwork"))]
fn register_container_format_extractors(
    registry: &mut crate::plugins::registry::DocumentExtractorRegistry,
) -> Result<()> {
    #[cfg(feature = "hwp")]
    registry.register_internal_if_absent(Arc::new(HwpExtractor::new()))?;

    #[cfg(feature = "hwpx")]
    registry.register_internal_if_absent(Arc::new(HwpxExtractor::new()))?;

    #[cfg(feature = "wordperfect")]
    registry.register_internal_if_absent(Arc::new(WordPerfectExtractor::new()))?;

    #[cfg(feature = "iwork")]
    {
        registry.register_internal_if_absent(Arc::new(PagesExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(NumbersExtractor::new()))?;
        registry.register_internal_if_absent(Arc::new(KeynoteExtractor::new()))?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(unused_mut, unused_variables)]
    fn assert_optional_format_extractors(extractor_names: &[String], expected_count: &mut usize) {
        let mut assert_present = |name: &str| {
            *expected_count += 1;
            assert!(extractor_names.contains(&name.to_string()));
        };

        #[cfg(feature = "sqlite")]
        assert_present("sqlite-extractor");

        #[cfg(feature = "parquet")]
        assert_present("parquet-extractor");

        #[cfg(any(feature = "ocr", feature = "ocr-wasm", feature = "ocr-pipeline"))]
        assert_present("image-extractor");

        #[cfg(feature = "xml")]
        {
            assert_present("xml-extractor");
            assert_present("jats-extractor");
            assert_present("docbook-extractor");
            assert_present("gpx-extractor");
            assert_present("gml-extractor");
        }

        #[cfg(all(feature = "xml", feature = "archives"))]
        assert_present("kmz-extractor");

        #[cfg(feature = "pdf")]
        assert_present("pdf-extractor");

        #[cfg(any(feature = "excel", feature = "excel-wasm"))]
        assert_present("excel-extractor");

        #[cfg(feature = "notebook")]
        assert_present("jupyter-extractor");

        #[cfg(feature = "mdx")]
        assert_present("mdx-extractor");

        #[cfg(feature = "html")]
        assert_present("html-extractor");

        #[cfg(all(feature = "email", feature = "html"))]
        assert_present("mhtml-extractor");

        #[cfg(feature = "tree-sitter")]
        assert_present("code-extractor");

        #[cfg(feature = "transcription")]
        assert_present("transcription");
    }

    #[allow(unused_mut, unused_variables)]
    fn assert_optional_container_extractors(extractor_names: &[String], expected_count: &mut usize) {
        let mut assert_present = |name: &str| {
            *expected_count += 1;
            assert!(extractor_names.contains(&name.to_string()));
        };

        #[cfg(feature = "office")]
        {
            assert_present("bibtex-extractor");
            assert_present("citation-extractor");
            assert_present("epub-extractor");
            assert_present("fictionbook-extractor");
            assert_present("rtf-extractor");
            assert_present("rst-extractor");
            assert_present("latex-extractor");
            assert_present("orgmode-extractor");
            assert_present("opml-extractor");
            assert_present("typst-extractor");
            assert_present("dbf-extractor");
            assert_present("shp-extractor");
            assert_present("shapefile-bundle-extractor");
            assert_present("dxf-extractor");
            assert_present("ifc-extractor");
            assert_present("iges-extractor");
            assert_present("onenote-extractor");
            assert_present("doc-extractor");
            assert_present("publisher-extractor");
            assert_present("works-extractor");
            assert_present("docx-extractor");
            assert_present("ppt-extractor");
            assert_present("pptx-extractor");
            assert_present("xps-extractor");
            assert_present("odt-extractor");
            assert_present("odp-extractor");
        }

        #[cfg(feature = "hwp")]
        assert_present("hwp-extractor");

        #[cfg(feature = "hwpx")]
        assert_present("hwpx-extractor");

        #[cfg(feature = "wordperfect")]
        assert_present("wordperfect-extractor");

        #[cfg(feature = "iwork")]
        {
            assert_present("iwork-pages-extractor");
            assert_present("iwork-numbers-extractor");
            assert_present("iwork-keynote-extractor");
        }

        #[cfg(feature = "email")]
        {
            assert_present("email-extractor");
            assert_present("pst-extractor");
            assert_present("mbox-extractor");
        }

        #[cfg(feature = "archives")]
        {
            assert_present("zip-extractor");
            assert_present("tar-extractor");
            assert_present("7z-extractor");
            assert_present("gzip-extractor");
        }
    }

    #[test]
    fn test_register_default_extractors() {
        let registry = get_document_extractor_registry();
        {
            let mut reg = registry.write();
            *reg = crate::plugins::registry::DocumentExtractorRegistry::new();
        }

        register_default_extractors().expect("Failed to register extractors");

        let reg = registry.read();
        let extractor_names = reg.list();

        let mut expected_count = 11;
        assert!(extractor_names.contains(&"plain-text-extractor".to_string()));
        assert!(extractor_names.contains(&"asciidoc-extractor".to_string()));
        assert!(extractor_names.contains(&"webvtt-extractor".to_string()));
        assert!(extractor_names.contains(&"srt-extractor".to_string()));
        assert!(extractor_names.contains(&"ass-extractor".to_string()));
        assert!(extractor_names.contains(&"ical-vcard-extractor".to_string()));
        assert!(extractor_names.contains(&"markdown-extractor".to_string()));
        assert!(extractor_names.contains(&"structured-extractor".to_string()));
        assert!(extractor_names.contains(&"djot-extractor".to_string()));
        assert!(extractor_names.contains(&"csv-extractor".to_string()));
        assert!(extractor_names.contains(&"doctags-extractor".to_string()));

        assert_optional_format_extractors(&extractor_names, &mut expected_count);
        assert_optional_container_extractors(&extractor_names, &mut expected_count);

        assert_eq!(
            extractor_names.len(),
            expected_count,
            "Expected {} extractors based on enabled features",
            expected_count
        );
    }

    #[test]
    fn test_ensure_initialized() {
        ensure_initialized().expect("Failed to ensure extractors initialized");
    }
}

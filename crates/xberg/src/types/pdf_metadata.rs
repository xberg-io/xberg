//! PDF-specific result metadata, defined in every build.

use serde::{Deserialize, Serialize};

/// PDF-specific metadata.
///
/// Contains metadata fields specific to PDF documents that are not in the common
/// `Metadata` structure. Common fields like title, authors, keywords, and dates
/// are at the `Metadata` level.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct PdfMetadata {
    /// PDF version (e.g., "1.7", "2.0")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_version: Option<String>,

    /// PDF producer (application that created the PDF)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub producer: Option<String>,

    /// Whether the PDF is encrypted/password-protected
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_encrypted: Option<bool>,

    /// First page width in points (1/72 inch)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,

    /// First page height in points (1/72 inch)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,

    /// Total number of pages in the PDF document
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,

    /// How strongly the document's most scan-like page resembles a scan, in `[0.0, 1.0]`.
    ///
    /// `None` when the document could not be inspected. A full-page raster with no
    /// visible text scores at least `0.85`; a born-digital slide with a full-bleed
    /// background image scores `0.50`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned_confidence: Option<f32>,

    /// Pages that look like scans (1-indexed), using the default confidence threshold.
    ///
    /// `None` when the document could not be inspected; empty when no page qualifies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scanned_pages: Option<Vec<u32>>,

    /// Pages whose text was dominated by fabricated character mappings (1-indexed):
    /// `MappingProvenance::Fallback`, a font whose glyph-to-Unicode mapping resolved to
    /// a value the extractor chose rather than read from the file (issue #1254). This is
    /// a fact about how the text was derived, independent of `scanned_pages`'s raster-based
    /// scan detection, and independent of whether the resulting text happens to look
    /// structurally like prose (issue #1667: a broken mapping that lands on ordinary
    /// letters and punctuation passes every character-shape check but is still fabricated).
    ///
    /// `None` when `OcrQualityThresholds::enable_provenance_ocr_routing` is `false`; empty
    /// when no page qualifies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fabricated_text_pages: Option<Vec<u32>>,

    /// Pages whose native text layer reads as no real detectable language (1-indexed): a
    /// `/ToUnicode` CMap (or other mapping tier) that resolves every glyph to *a* character,
    /// consistently the WRONG one (e.g. a ROT-shifted mapping), so the page is structurally
    /// indistinguishable from real prose to `fabricated_text_pages`'s provenance check and to
    /// every character-shape heuristic (issue #1696; issue #1667's `quality_score: 1.0` with
    /// no warning on such a page is the same underlying gap). This is a content-plausibility
    /// fact, independent of `fabricated_text_pages` and of `scanned_pages`.
    ///
    /// `None` when `OcrQualityThresholds::enable_plausibility_ocr_routing` is `false`; empty
    /// when no page qualifies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implausible_text_pages: Option<Vec<u32>>,

    /// Pages the `auto` layout strategy skipped (1-indexed).
    ///
    /// `None` unless layout detection ran with `LayoutStrategy::Auto`; empty
    /// when the gate selected every page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_gated_pages: Option<Vec<u32>>,

    /// Why the `auto` layout gate selected or skipped each page.
    ///
    /// Index `i` is page `i + 1`. Snake_case values such as `math_text`,
    /// `table_text`, or `plain_text` and `blank_page` (the skip reasons).
    /// `None` unless layout detection ran with `LayoutStrategy::Auto`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout_gate_reasons: Option<Vec<String>>,
}

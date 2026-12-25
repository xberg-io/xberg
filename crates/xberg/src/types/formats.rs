//! Format-specific extraction results and OCR configuration types.

use bytes::Bytes;
use serde::de::value::MapAccessDeserializer;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;

use super::extraction::ExtractedImage;
use super::metadata::PptxMetadata;
use super::page::{PageContent, PageStructure};

/// Deserialize `T` from an object only: a derived struct would also accept an array of its fields.
pub(super) fn deserialize_named<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Named<T>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for Named<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object with named fields")
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(Named(PhantomData))
}

/// Deserialize a language field that accepts either a string or a list of strings.
fn deserialize_languages<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error;

    let value: serde_json::Value = serde_json::Value::deserialize(deserializer)?;

    match value {
        serde_json::Value::String(s) => {
            if s.contains('+') {
                Ok(s.split('+').map(|l| l.to_string()).collect())
            } else {
                Ok(vec![s])
            }
        }
        serde_json::Value::Array(arr) => arr
            .into_iter()
            .map(|v| {
                v.as_str()
                    .map(String::from)
                    .ok_or_else(|| Error::custom("each language must be a string"))
            })
            .collect(),
        _ => Err(Error::custom(
            "language must be a string (e.g., \"eng\") or an array of strings (e.g., [\"eng\", \"deu\"])",
        )),
    }
}

/// Deserialize `thresholding_method`: an integer (`0`-`2`), or the legacy `bool` a pre-GH#1784
/// config may send (`false` -> `0` Otsu, `true` -> `1` LeptonicaOtsu, its old "adaptive" doc).
fn deserialize_thresholding_method<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error;
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Bool(false) => Ok(0),
        serde_json::Value::Bool(true) => Ok(1),
        serde_json::Value::Number(n) => n
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| Error::custom("thresholding_method must be an integer (0-2)")),
        _ => Err(Error::custom("thresholding_method must be an integer (0-2) or a bool")),
    }
}

/// Excel workbook representation.
///
/// Contains all sheets from an Excel file (.xlsx, .xls, etc.) with
/// extracted content and metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcelWorkbook {
    /// All sheets in the workbook
    pub sheets: Vec<ExcelSheet>,
    /// Workbook-level metadata (author, creation date, etc.)
    pub metadata: HashMap<String, String>,
    /// Collaborative-edit revision headers from `xl/revisions/revisionHeaders.xml`.
    ///
    /// Populated for legacy shared-workbook `.xlsx` files that contain the
    /// `xl/revisions/` directory. Each `<header>` element maps to one
    /// `DocumentRevision { kind: FormatChange }` carrying the header's `guid`
    /// (→ `revision_id`), `userName` (→ `author`), and `dateTime` (→ `timestamp`).
    /// `anchor` and `delta` are `None`/empty for v1 (per-cell log parsing is a
    /// follow-up). `None` when `xl/revisions/revisionHeaders.xml` is absent.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub revisions: Option<Vec<super::revisions::DocumentRevision>>,
}

/// Single Excel worksheet.
///
/// Represents one sheet from an Excel workbook with its content
/// converted to Markdown format and dimensional statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcelSheet {
    /// Sheet name as it appears in Excel
    pub name: String,
    /// Sheet content converted to Markdown tables
    pub markdown: String,
    /// Number of rows
    pub row_count: usize,
    /// Number of columns
    pub col_count: usize,
    /// Total number of non-empty cells
    pub cell_count: usize,
    /// Pre-extracted table cells (2D vector of cell values)
    /// Populated during markdown generation to avoid re-parsing markdown.
    /// None for empty sheets.
    #[serde(skip)]
    pub table_cells: Option<Vec<Vec<String>>>,
}

/// XML extraction result.
///
/// Contains extracted text content from XML files along with
/// structural statistics about the XML document.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(not(feature = "xml"), allow(dead_code))]
pub(crate) struct XmlExtractionResult {
    /// Extracted text content (XML structure filtered out)
    pub content: String,
    /// Total number of XML elements processed
    pub element_count: usize,
    /// List of unique element names found (sorted)
    pub unique_elements: Vec<String>,
}

/// A hyperlink discovered in a presentation slide.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(not(feature = "office"), allow(dead_code))]
pub(crate) struct PresentationHyperlink {
    /// Link destination.
    pub url: String,
    /// Optional visible label.
    pub label: Option<String>,
}

#[derive(Deserialize)]
#[cfg_attr(not(feature = "office"), allow(dead_code))]
struct PresentationHyperlinkWire {
    url: String,
    #[serde(default)]
    label: Option<String>,
}

impl<'de> Deserialize<'de> for PresentationHyperlink {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let PresentationHyperlinkWire { url, label } = deserialize_named(deserializer)?;
        Ok(Self { url, label })
    }
}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for PresentationHyperlink {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{Object, ObjectBuilder, SchemaType, Type};

        let nullable_string = ObjectBuilder::new()
            .schema_type(SchemaType::from_iter([Type::String, Type::Null]))
            .build();

        ObjectBuilder::new()
            .property("url", Object::with_type(Type::String))
            .required("url")
            .property("label", nullable_string)
            .required("label")
            .into()
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for PresentationHyperlink {}

impl From<(String, Option<String>)> for PresentationHyperlink {
    fn from((url, label): (String, Option<String>)) -> Self {
        Self { url, label }
    }
}

impl From<PresentationHyperlink> for (String, Option<String>) {
    fn from(hyperlink: PresentationHyperlink) -> Self {
        (hyperlink.url, hyperlink.label)
    }
}

/// PowerPoint (PPTX) extraction result.
///
/// Contains extracted slide content, metadata, and embedded images/tables.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(not(feature = "office"), allow(dead_code))]
pub(crate) struct PptxExtractionResult {
    /// Extracted text content from all slides
    pub content: String,
    /// Presentation metadata
    pub metadata: PptxMetadata,
    /// Total number of slides
    pub slide_count: usize,
    /// Total number of embedded images
    pub image_count: usize,
    /// Total number of tables
    pub table_count: usize,
    /// Extracted images from the presentation
    pub images: Vec<ExtractedImage>,
    /// Slide structure with boundaries (when page tracking is enabled)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_structure: Option<PageStructure>,
    /// Per-slide content (when page tracking is enabled)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_contents: Option<Vec<PageContent>>,
    /// Hyperlinks discovered in slides.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub hyperlinks: Vec<PresentationHyperlink>,
    /// Office metadata extracted from docProps/core.xml and docProps/app.xml.
    ///
    /// Contains keys like "title", "author", "created_by", "subject", "keywords",
    /// "modified_by", "created_at", "modified_at", etc.
    #[serde(skip_serializing_if = "HashMap::is_empty", default)]
    pub office_metadata: HashMap<String, String>,
    /// Slide comments as revisions.
    ///
    /// Each comment in a comment part a slide links, and each reply in a threaded one,
    /// becomes a `DocumentRevision { kind: Comment }` with author (resolved from
    /// `ppt/commentAuthors.xml` or `ppt/authors.xml`), ISO-8601 timestamp, and
    /// `RevisionAnchor::Slide { index }` giving the slide's position in the presentation.
    /// `None` when no slide links a comment part.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub revisions: Option<Vec<super::revisions::DocumentRevision>>,
}

/// Email extraction result.
///
/// Complete representation of an extracted email message (.eml or .msg)
/// including headers, body content, and attachments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailExtractionResult {
    /// Email subject line
    pub subject: Option<String>,
    /// Sender email address
    pub from_email: Option<String>,
    /// Primary recipient email addresses
    pub to_emails: Vec<String>,
    /// CC recipient email addresses
    pub cc_emails: Vec<String>,
    /// BCC recipient email addresses
    pub bcc_emails: Vec<String>,
    /// Email date/timestamp
    pub date: Option<String>,
    /// Message-ID header value
    pub message_id: Option<String>,
    /// Plain text version of the email body
    pub plain_text: Option<String>,
    /// HTML version of the email body
    pub html_content: Option<String>,
    /// Cleaned/processed text content.
    pub content: String,
    /// List of email attachments
    pub attachments: Vec<EmailAttachment>,
    /// Additional email headers and metadata
    pub metadata: HashMap<String, String>,
}

/// Email attachment representation.
///
/// Contains metadata and optionally the content of an email attachment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailAttachment {
    /// Attachment name (from Content-Disposition header)
    pub name: Option<String>,
    /// Filename of the attachment
    pub filename: Option<String>,
    /// MIME type of the attachment
    pub mime_type: Option<String>,
    /// Size in bytes
    pub size: Option<usize>,
    /// Whether this attachment is an image
    pub is_image: bool,
    /// Attachment data (if extracted).
    /// Uses `bytes::Bytes` for cheap cloning of large buffers.
    pub data: Option<Bytes>,
}

/// Source raster for raw OCR performed after the native workspace downscale.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(alef, alef(skip))]
pub(crate) struct RawOcrSourceFrame {
    pub(crate) dimensions: (u32, u32),
}

/// Private receipt for one fresh hOCR realization. It never crosses a cache or public wire.
#[derive(Debug, Clone)]
#[cfg_attr(alef, alef(skip))]
#[cfg_attr(
    not(any(feature = "ocr", all(feature = "pdf", feature = "ocr-pipeline"))),
    allow(dead_code)
)]
pub(crate) struct RetainedHocrRead {
    pub(crate) transcript: String,
    pub(crate) dimensions: (u32, u32),
    pub(crate) occurrences: Vec<RetainedHocrOccurrence>,
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    pub(crate) inline_page: Option<RetainedHocrProjection>,
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    pub(crate) plain_document: Option<RetainedHocrProjection>,
}

#[derive(Debug, Clone)]
#[cfg_attr(alef, alef(skip))]
#[cfg_attr(not(feature = "ocr"), allow(dead_code))]
pub(crate) struct RetainedHocrProjection {
    pub(crate) text: String,
    pub(crate) ranges: Vec<(usize, std::ops::Range<usize>)>,
}

#[derive(Debug, Clone)]
#[cfg_attr(alef, alef(skip))]
#[cfg_attr(
    not(any(feature = "ocr", all(feature = "pdf", feature = "ocr-pipeline"))),
    allow(dead_code)
)]
pub(crate) struct RetainedHocrOccurrence {
    pub(crate) id: usize,
    pub(crate) element: super::internal::InternalElementId,
    pub(crate) element_bytes: std::ops::Range<usize>,
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    pub(crate) owner_bytes: std::ops::Range<usize>,
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    pub(crate) owner_bounds: Option<super::extraction::BoundingBox>,
    pub(crate) transcript_bytes: std::ops::Range<usize>,
    pub(crate) bounds: [u32; 4],
}

#[cfg(any(feature = "ocr", all(feature = "pdf", feature = "ocr-pipeline")))]
impl RetainedHocrRead {
    pub(crate) fn matches(
        &self,
        transcript: &str,
        dimensions: (u32, u32),
        document: &super::internal::InternalDocument,
    ) -> bool {
        if self.transcript != transcript
            || dimensions != self.dimensions
            || self.occurrences.is_empty()
            || document.elements.len() > 1024
        {
            return false;
        }
        let mut ids = std::collections::HashSet::new();
        self.occurrences.iter().all(|receipt| {
            let [left, top, right, bottom] = receipt.bounds;
            let Some(text) = transcript.get(receipt.transcript_bytes.clone()) else {
                return false;
            };
            if text.is_empty()
                || left >= right
                || top >= bottom
                || right > dimensions.0
                || bottom > dimensions.1
                || !ids.insert(receipt.id)
            {
                return false;
            }
            let mut owners = document.elements.iter().filter(|element| element.id == receipt.element);
            owners
                .next()
                .is_some_and(|element| element.text.get(receipt.element_bytes.clone()) == Some(text))
                && owners.next().is_none()
        })
    }
}

/// OCR extraction result.
///
/// Result of performing OCR on an image or scanned document,
/// including recognized text and detected tables.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OcrExtractionResult {
    /// Recognized text content
    pub content: String,
    /// Original MIME type of the processed image
    pub mime_type: String,
    /// OCR processing metadata (confidence scores, language, etc.)
    pub metadata: HashMap<String, serde_json::Value>,
    /// Tables detected and extracted via OCR
    pub tables: Vec<OcrTable>,
    /// Structured OCR elements with bounding boxes and confidence scores.
    /// Available when TSV output is requested or table detection is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr_elements: Option<Vec<super::OcrElement>>,
    /// Structured document produced from hOCR parsing.
    /// Carries paragraph structure, bounding boxes, and confidence scores
    /// that the flattened `content` string discards.
    #[serde(skip)]
    #[allow(dead_code)]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) internal_document: Option<super::internal::InternalDocument>,
    #[serde(skip)]
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    #[cfg_attr(alef, alef(skip))]
    pub(crate) raw_ocr_source_frame: Option<RawOcrSourceFrame>,
    #[serde(skip)]
    #[cfg_attr(alef, alef(skip))]
    #[cfg_attr(not(feature = "ocr"), allow(dead_code))]
    pub(crate) retained_hocr_read: Option<RetainedHocrRead>,
}

impl OcrExtractionResult {
    /// Create an OCR extraction result without an internal hOCR document.
    #[must_use]
    pub fn new(
        content: String,
        mime_type: String,
        metadata: HashMap<String, serde_json::Value>,
        tables: Vec<OcrTable>,
        ocr_elements: Option<Vec<super::OcrElement>>,
    ) -> Self {
        Self {
            content,
            mime_type,
            metadata,
            tables,
            ocr_elements,
            internal_document: None,
            raw_ocr_source_frame: None,
            retained_hocr_read: None,
        }
    }
}

/// Table detected via OCR.
///
/// Represents a table structure recognized during OCR processing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrTable {
    /// Table cells as a 2D vector (rows × columns)
    pub cells: Vec<Vec<String>>,
    /// Markdown representation of the table
    pub markdown: String,
    /// Page number where the table was found (1-indexed)
    pub page_number: u32,
    /// Bounding box of the table in pixel coordinates (from OCR word positions).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(default)]
    pub bounding_box: Option<OcrTableBoundingBox>,
}

/// Bounding box for an OCR-detected table in pixel coordinates.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct OcrTableBoundingBox {
    /// Left x-coordinate (pixels)
    pub left: u32,
    /// Top y-coordinate (pixels)
    pub top: u32,
    /// Right x-coordinate (pixels)
    pub right: u32,
    /// Bottom y-coordinate (pixels)
    pub bottom: u32,
}

/// Image preprocessing configuration for OCR.
///
/// These settings control how images are preprocessed before OCR to improve
/// text recognition quality. Different preprocessing strategies work better
/// for different document types.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(default, deny_unknown_fields)]
pub struct ImagePreprocessingConfig {
    /// Target DPI for the image (300 is standard, 600 for small text).
    ///
    /// Forced whole-document PDF OCR with the registered built-in Tesseract backend renders
    /// native page content at this density before normalization when a preprocessing block
    /// is configured and this value exceeds 150. This includes the synthesized classical
    /// pipeline and a block that only sets another option: omitted `target_dpi` defaults to 300.
    /// Without a preprocessing block, the default PDF render remains 150 DPI.
    ///
    /// Precedence, highest first: an `images` block that sets any of `target_dpi`, `min_dpi`,
    /// `max_dpi`, `max_image_dimension` or `auto_adjust_dpi`, even to its default value; the
    /// detected full-page scan density; this value. An `images` block that sets none of them
    /// leaves the render alone.
    /// Selected-page OCR, prepared rasters, custom backends, explicit OCR pipelines and VLM
    /// fallback retain their source-render policy. Mixed native-and-OCR routes likewise keep
    /// the source render while layout detection is active or a hidden text layer is being
    /// probed. Existing raster memory and dimension limits can cap both rendering and
    /// normalization; increasing this value cannot recover detail from a supplied raster. Set
    /// `images.target_dpi` on
    /// [`ExtractionConfig`](crate::core::config::ExtractionConfig) to configure PDF rendering
    /// independently of preprocessing.
    pub target_dpi: i32,

    /// Auto-detect and correct image rotation.
    pub auto_rotate: bool,

    /// Correct skew (tilted images). Must be `false` with `none` or `off` binarization.
    pub deskew: bool,

    /// Remove noise from the image.
    pub denoise: bool,

    /// Enhance contrast for better text visibility. With `none` or `off` binarization, this
    /// applies background normalization and sharpening while preserving grayscale pixels.
    pub contrast_enhance: bool,

    /// Binarization method: "none" (alias "off"), "otsu", "sauvola", or "adaptive".
    /// `deskew` must be `false` when this is `none` or `off`.
    pub binarization_method: String,

    /// Invert colors (white text on black → black on white).
    pub invert_colors: bool,

    /// Normalize shaded table rows (e.g. a subtotal row on a light or dark fill) before
    /// binarization, so each shaded band is stretched to its own dark-text-on-white
    /// polarity instead of being lost to a single whole-page threshold (GH#1785).
    ///
    /// This is a per-band step, not a replacement for `binarization_method`: no single
    /// whole-page method recovers every fill color, and the per-band step itself can
    /// regress a row style it does not fully model (e.g. a mid-grey fill with white
    /// text), so it defaults to `false` rather than being enabled unconditionally.
    ///
    /// Has no effect when `binarization_method` is `"none"` or `"off"` **and** `contrast_enhance`
    /// is `true`: that path re-reads the original image to apply background normalization and
    /// sharpening, discarding the per-band result. A `WARN` is emitted when the option is
    /// requested in that combination (GH#1837).
    pub normalize_shaded_rows: bool,

    /// Leave rasters whose source resolution is below `target_dpi` at their own resolution instead
    /// of upscaling them.
    ///
    /// The built-in Tesseract preprocessing path normally resamples a lower-density raster up to
    /// `target_dpi`; this option keeps its pixels unresampled and reports the real source
    /// resolution to Tesseract. Rasters already above `target_dpi` and the
    /// `max_image_dimension` clamp are still resized as before.
    ///
    /// Skipping the upscale trades accuracy on low-density input for speed and memory. On a
    /// 96 DPI scanned page, skipping the upscale raised character error rate from 1.16% to 2.56%
    /// (issue #3791). Defaults to `false`.
    pub skip_upscale: bool,
}

impl Default for ImagePreprocessingConfig {
    fn default() -> Self {
        Self {
            target_dpi: 300,
            auto_rotate: false,
            deskew: true,
            denoise: false,
            contrast_enhance: false,
            binarization_method: "otsu".to_string(),
            invert_colors: false,
            normalize_shaded_rows: false,
            skip_upscale: false,
        }
    }
}

/// The form Tesseract's read of a page is returned in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum TesseractOutputFormat {
    /// Plain text.
    Text,
    /// Markdown.
    #[default]
    Markdown,
    /// hOCR markup with word and line coordinates.
    Hocr,
    /// Tesseract's tab-separated word table.
    Tsv,
}

impl TesseractOutputFormat {
    /// The serialized spelling.
    #[cfg_attr(alef, alef(skip))]
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Hocr => "hocr",
            Self::Tsv => "tsv",
        }
    }
}

/// Tesseract OCR configuration.
///
/// Provides fine-grained control over Tesseract OCR engine parameters.
/// Most users can use the defaults, but these settings allow optimization
/// for specific document types (invoices, handwriting, etc.).
///
/// **This is the public-facing counterpart of `ocr::types::TesseractConfig`
/// (the internal, engine-facing representation with `u8`/`String` fields instead of
/// `i32`/`Vec<String>`).** They are two independent struct definitions bridged only by
/// an explicit `From<&TesseractConfig> for crate::ocr::types::TesseractConfig` impl in
/// `ocr/types.rs` — that conversion carries field *values* across, but each struct keeps
/// its own `Default` impl, and the conversion does nothing to keep those two defaults in
/// sync. Several production call sites (`extractors::image::apply_default_tesseract_psm`,
/// `configured_region_ocr`, `sparse_image_ocr_fallback_config`) construct *this* struct's
/// default and convert it, bypassing the internal struct's `Default` entirely — so if the
/// two defaults disagree, standalone image OCR silently uses this struct's value while
/// PDF-embedded OCR (which can reach the internal `Default` directly when no
/// `tesseract_config` is set) uses the other. When changing a default here, also update
/// `ocr::types::TesseractConfig::default`, and vice versa.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(default, deny_unknown_fields)]
pub struct TesseractConfig {
    /// Language code(s) for OCR recognition. For Tesseract, languages are joined with "+".
    ///
    /// A list is the canonical form and the only form accepted by the binding
    /// object APIs (Python, Node, PHP, WASM, etc.): `["eng", "deu"]`. When
    /// deserializing from a config file, JSON body, or the REST/MCP API, a
    /// single string is also accepted, either as one code ("eng") or
    /// "+"-joined ("eng+deu").
    #[serde(deserialize_with = "deserialize_languages")]
    pub language: Vec<String>,

    /// Page Segmentation Mode (1-13).
    ///
    /// PSM 0 is rejected: Tesseract's `PSM_OSD_ONLY` performs orientation and script
    /// detection with no character recognition, so it cannot satisfy a text-extraction
    /// request and previously yielded an empty document (GH#1586).
    ///
    /// `None` (the default) means the caller made no explicit choice: the extraction
    /// pipeline applies its own context-appropriate PSM (whole-image PSM 11, vertical-
    /// language PSM 5, layout-region PSM 6, or the sparse-text retry's PSM 3) exactly as
    /// it would with no `TesseractConfig` at all — see issue #1573. Setting any other
    /// field on this struct no longer changes that behaviour.
    ///
    /// A rendered PDF page (`force_ocr` / `force_ocr_pages` / scanned-page OCR) that is one
    /// full-page scan gets the same whole-image PSM as standalone image OCR of that raster
    /// (11, or 5 for a vertical language), so the scan needs no explicit `psm` (GH#1786). A
    /// page that is not a scan, such as forced OCR of a vector page, keeps the engine's
    /// automatic-layout PSM (3).
    ///
    /// Common explicit values:
    /// - 3: Fully automatic page segmentation (native engine default)
    /// - 6: Assume a single uniform block of text (WASM engine default — avoids
    ///   layout-analysis hang)
    /// - 11: Sparse text with no particular order
    #[serde(skip_serializing_if = "Option::is_none")]
    pub psm: Option<i32>,

    /// Form of the recognized content. Default: `markdown`.
    pub output_format: TesseractOutputFormat,

    /// OCR Engine Mode (0-3).
    ///
    /// - 0: Legacy engine only
    /// - 1: Neural nets (LSTM) only (usually best)
    /// - 2: Legacy + LSTM
    /// - 3: Default (based on what's available)
    pub oem: i32,

    /// Minimum confidence threshold (0.0-100.0).
    ///
    /// Words with confidence below this threshold may be rejected or flagged.
    pub min_confidence: f64,

    /// Image preprocessing configuration.
    ///
    /// Controls how images are preprocessed before OCR. Can significantly
    /// improve quality for scanned documents or low-quality images.
    #[serde(skip_serializing_if = "Option::is_none")]
    // A bare `default` suppresses the `null` the container's serde default would advertise. ~keep
    #[cfg_attr(feature = "api", schema(nullable = false, default))]
    pub preprocessing: Option<ImagePreprocessingConfig>,

    /// Enable automatic table detection and reconstruction
    pub enable_table_detection: bool,

    /// Minimum confidence threshold for table detection (0.0-1.0)
    pub table_min_confidence: f64,

    /// Column threshold for table detection (pixels)
    pub table_column_threshold: i32,

    /// Row threshold ratio for table detection (0.0-1.0)
    pub table_row_threshold_ratio: f64,

    /// Enable OCR result caching
    pub use_cache: bool,

    /// Use pre-adapted templates for character classification
    pub classify_use_pre_adapted_templates: bool,

    /// Enable N-gram language model.
    ///
    /// Kept on by default (see [`Self::default`] and
    /// `ocr::types::TesseractConfig::language_model_ngram_on` for the rationale);
    /// keep this field's default in sync with the internal struct's.
    pub language_model_ngram_on: bool,

    /// Don't reject good words during block-level processing
    pub tessedit_dont_blkrej_good_wds: bool,

    /// Don't reject good words during row-level processing
    pub tessedit_dont_rowrej_good_wds: bool,

    /// Enable dictionary correction
    pub tessedit_enable_dict_correction: bool,

    /// Whitelist of allowed characters (empty = all allowed)
    pub tessedit_char_whitelist: String,

    /// Blacklist of forbidden characters (empty = none forbidden)
    pub tessedit_char_blacklist: String,

    /// Use primary language params model
    pub tessedit_use_primary_params_model: bool,

    /// Variable-width space detection
    pub textord_space_size_is_variable: bool,

    /// Tesseract image-binarization method (0-2): 0 = Otsu (default), 1 = LeptonicaOtsu,
    /// 2 = Sauvola. Sent to Tesseract's integer `thresholding_method` engine variable.
    ///
    /// GH#1784: used to be a `bool` sent as `"true"`/`"false"`, silently ignored by
    /// Tesseract's integer parser. A config for the old field still deserializes: `false` ->
    /// `0` (Otsu, the prior no-op), `true` -> `1` (LeptonicaOtsu, the old "adaptive" doc).
    #[serde(deserialize_with = "deserialize_thresholding_method")]
    pub thresholding_method: i32,
}

impl Default for TesseractConfig {
    fn default() -> Self {
        Self {
            language: vec!["eng".to_string()],
            psm: None,
            output_format: TesseractOutputFormat::Markdown,
            oem: 3,
            min_confidence: 0.0,
            preprocessing: None,
            enable_table_detection: true,
            table_min_confidence: 0.0,
            table_column_threshold: 50,
            table_row_threshold_ratio: 0.5,
            use_cache: true,
            classify_use_pre_adapted_templates: true,
            // Must match crate::ocr::types::TesseractConfig::default() — see the struct-level
            // doc comment above for why the two defaults can silently diverge otherwise.
            language_model_ngram_on: true,
            tessedit_dont_blkrej_good_wds: true,
            tessedit_dont_rowrej_good_wds: true,
            tessedit_enable_dict_correction: true,
            tessedit_char_whitelist: String::new(),
            tessedit_char_blacklist: String::new(),
            tessedit_use_primary_params_model: true,
            textord_space_size_is_variable: true,
            thresholding_method: 0,
        }
    }
}

/// Image preprocessing metadata.
///
/// Tracks the transformations applied to an image during OCR preprocessing,
/// including DPI normalization, resizing, and resampling.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PixelDimensions {
    /// Width in pixels.
    pub width: usize,
    /// Height in pixels.
    pub height: usize,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PixelDimensionsWire {
    Positional((usize, usize)),
    Named { width: usize, height: usize },
}

impl<'de> Deserialize<'de> for PixelDimensions {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match PixelDimensionsWire::deserialize(deserializer)? {
            PixelDimensionsWire::Positional(dimensions) => dimensions.into(),
            PixelDimensionsWire::Named { width, height } => Self { width, height },
        })
    }
}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for PixelDimensions {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{Object, ObjectBuilder, Type};

        ObjectBuilder::new()
            .property("width", Object::with_type(Type::Integer))
            .required("width")
            .property("height", Object::with_type(Type::Integer))
            .required("height")
            .into()
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for PixelDimensions {}

impl From<(usize, usize)> for PixelDimensions {
    fn from((width, height): (usize, usize)) -> Self {
        Self { width, height }
    }
}

impl From<PixelDimensions> for (usize, usize) {
    fn from(dimensions: PixelDimensions) -> Self {
        (dimensions.width, dimensions.height)
    }
}

/// Horizontal and vertical image resolution in dots per inch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct ImageDpi {
    /// Horizontal resolution.
    pub horizontal: f64,
    /// Vertical resolution.
    pub vertical: f64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ImageDpiWire {
    Positional((f64, f64)),
    Named { horizontal: f64, vertical: f64 },
}

impl<'de> Deserialize<'de> for ImageDpi {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match ImageDpiWire::deserialize(deserializer)? {
            ImageDpiWire::Positional(dpi) => dpi.into(),
            ImageDpiWire::Named { horizontal, vertical } => Self { horizontal, vertical },
        })
    }
}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for ImageDpi {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{Object, ObjectBuilder, Type};

        ObjectBuilder::new()
            .property("horizontal", Object::with_type(Type::Number))
            .required("horizontal")
            .property("vertical", Object::with_type(Type::Number))
            .required("vertical")
            .into()
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for ImageDpi {}

impl From<(f64, f64)> for ImageDpi {
    fn from((horizontal, vertical): (f64, f64)) -> Self {
        Self { horizontal, vertical }
    }
}

impl From<ImageDpi> for (f64, f64) {
    fn from(dpi: ImageDpi) -> Self {
        (dpi.horizontal, dpi.vertical)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ImagePreprocessingMetadata {
    /// Original image dimensions in pixels.
    pub original_dimensions: PixelDimensions,
    /// Original image resolution.
    pub original_dpi: ImageDpi,
    /// Target DPI from configuration
    pub target_dpi: i32,
    /// Scaling factor applied to the image
    pub scale_factor: f64,
    /// Whether DPI was auto-adjusted based on content
    pub auto_adjusted: bool,
    /// Final DPI after processing
    pub final_dpi: i32,
    /// New dimensions after resizing (if resized).
    pub new_dimensions: Option<PixelDimensions>,
    /// Resampling algorithm used ("LANCZOS3", "CATMULLROM", etc.)
    pub resample_method: String,
    /// Whether dimensions were clamped to max_image_dimension
    pub dimension_clamped: bool,
    /// Calculated optimal DPI (if auto_adjust_dpi enabled)
    pub calculated_dpi: Option<i32>,
    /// Whether resize was skipped (dimensions already optimal)
    pub skipped_resize: bool,
    /// Error message if resize failed
    pub resize_error: Option<String>,
}
#[cfg_attr(alef, alef(skip))]
/// Image extraction DPI configuration (internal use).
///
/// **Note:** This is an internal type used for image preprocessing.
/// For the main extraction configuration, see [`crate::core::config::ExtractionConfig`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageDpiConfig {
    /// Target DPI for image normalization
    pub target_dpi: i32,
    /// Maximum image dimension (width or height)
    pub max_image_dimension: i32,
    /// Whether to auto-adjust DPI based on content
    pub auto_adjust_dpi: bool,
    /// Minimum DPI threshold
    pub min_dpi: i32,
    /// Maximum DPI threshold
    pub max_dpi: i32,
    /// Never upscale a raster below `target_dpi`; keep it at its source resolution.
    pub skip_upscale: bool,
}

impl Default for ImageDpiConfig {
    fn default() -> Self {
        Self {
            target_dpi: 300,
            max_image_dimension: 4096,
            auto_adjust_dpi: true,
            min_dpi: 72,
            max_dpi: 600,
            skip_upscale: false,
        }
    }
}

/// Build the internal DPI/dimension config from the public,
/// user-facing `ImageExtractionConfig` (issue #209: `target_dpi`, `max_image_dimension`,
/// `auto_adjust_dpi`, `min_dpi`, and `max_dpi` were parsed into `ImageExtractionConfig`
/// but never read anywhere — every caller defaulted this struct instead of building it
/// from the extraction config).
impl From<&crate::core::config::ImageExtractionConfig> for ImageDpiConfig {
    fn from(config: &crate::core::config::ImageExtractionConfig) -> Self {
        let defaults = Self::default();
        Self {
            target_dpi: config.target_dpi.unwrap_or(defaults.target_dpi),
            max_image_dimension: config
                .max_image_dimension
                .map_or(defaults.max_image_dimension, |dimension| {
                    i32::try_from(dimension).unwrap_or(i32::MAX)
                }),
            auto_adjust_dpi: config.auto_adjust_dpi.unwrap_or(defaults.auto_adjust_dpi),
            min_dpi: config.min_dpi.unwrap_or(defaults.min_dpi),
            max_dpi: config.max_dpi.unwrap_or(defaults.max_dpi),
            skip_upscale: false,
        }
    }
}

#[cfg(test)]
mod tests;

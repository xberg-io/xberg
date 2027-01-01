//! Feature-specific configuration types for extraction.
//!
//! This module contains configuration structs for specific extraction features:
//! - Image extraction and processing
//! - Token reduction
//! - Language detection

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::types::ExtractedDocument;

/// Spreadsheet extraction options.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "1.6.0"))]
pub struct SpreadsheetConfig {
    /// Render only what the saved workbook shows (default: `false`).
    ///
    /// Hidden and very-hidden sheets, hidden or zero-width columns, and hidden or
    /// zero-height rows are omitted; cells covered by a merged range are left blank;
    /// and each value is rendered with its saved number format. Saved formula results
    /// are still used. The default keeps the raw extraction behavior, including hidden
    /// content and unformatted numeric values.
    ///
    /// This applies to extracted content only. Workbook metadata keeps the raw
    /// workbook's data: `formulas_<sheet>`, `hyperlinks_<sheet>` and `hidden_sheets`
    /// still describe hidden sheets, rows and columns.
    ///
    /// `.xls` and `.xlsx` (including `.xlsm` and `.xltm`) read visibility and formats
    /// from the workbook. Legacy `.xls` reads the BIFF records calamine does not expose:
    /// row and column visibility, cell formats, and merged ranges. A workbook whose
    /// visibility records cannot be read keeps the hidden content and reports the
    /// limitation through an `excel_final_view` processing warning.
    ///
    /// Other spreadsheet containers apply final view only in part. `.xlam` hides hidden
    /// sheets, blanks merged ranges and applies saved number formats, but keeps hidden
    /// rows and columns. `.xlsb` hides hidden sheets and blanks merged ranges only;
    /// `.ods` hides hidden sheets only. Hidden rows, hidden columns and number formats
    /// are not applied there.
    ///
    /// Number formats are rendered best-effort. `.xls` reads BIFF8 `FORMAT` records
    /// only; `CONTINUE` strings are not merged, so a format split across records falls
    /// back to the raw value. Exotic formats (fractions, scientific notation, and
    /// conditions or colours beyond simple sections) also fall back to the raw value
    /// rather than printing a guess.
    #[serde(default)]
    pub final_view: bool,
}

/// ~keep: Selects which evidence is authoritative when Xberg infers a MIME type.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "1.1.0"))]
#[serde(rename_all = "snake_case")]
pub enum MimeDetectionPolicy {
    /// ~keep: Prefer a supported content signature, falling back to the filename extension.
    #[default]
    PreferContent,
    /// ~keep: Trust a supported filename extension without reading content for detection.
    ///
    /// # Security
    ///
    /// Filenames are attacker-controlled input in uploads and downloads. Use this only for trusted sources;
    /// otherwise a misleading extension can route arbitrary content to the wrong extractor.
    TrustExtension,
    /// ~keep: Ignore the filename extension and require content-based detection.
    ContentOnly,
}

/// Target format for re-encoding extracted images.
///
/// Controls whether and how extracted images are normalised to a uniform
/// container format before being returned in `ExtractedDocument.images`.
/// The default (`Native`) preserves the format produced by each extractor
/// without any additional encode pass.
///
/// Callers that need uniform output — e.g. cloud pipelines that always store
/// WebP thumbnails — set this once on `ImageExtractionConfig.output_format`
/// rather than re-encoding downstream.
///
/// # Serde shape
///
/// Uses a tagged enum: `{"type": "native"}`, `{"type": "png"}`,
/// `{"type": "jpeg", "quality": 90}`, etc.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageOutputFormat {
    /// Preserve whatever format the extractor produced (default).
    ///
    /// No re-encode pass is performed. `ExtractedImage.format` reflects the
    /// source format: JPEG for embedded PDF images, PNG for rasterised content,
    /// or the native container format from office documents.
    #[default]
    Native,

    /// Re-encode all extracted images as PNG (lossless).
    Png,

    /// Re-encode all extracted images as JPEG at the given quality level.
    ///
    /// `quality` must be in `1..=100`. Values outside this range are clamped
    /// and a warning is emitted. Higher values produce larger files with less
    /// artefacting; 85 is a reasonable default.
    Jpeg {
        /// JPEG quality (1–100, default 85).
        #[serde(default = "default_jpeg_quality")]
        quality: u8,
    },

    /// Re-encode all extracted images as WebP at the given quality level.
    ///
    /// `quality` must be in `1..=100`. Values outside this range are clamped
    /// and a warning is emitted. 80 is a reasonable default.
    Webp {
        /// WebP quality (1–100, default 80).
        #[serde(default = "default_webp_quality")]
        quality: u8,
    },

    /// Re-encode all extracted images as HEIF/HEIC at the given quality level.
    ///
    /// `quality` must be in `1..=100`. Values outside this range are clamped
    /// and a warning is emitted. 80 is a reasonable default.
    ///
    /// The encode path requires the `heic` feature; on builds without it, selecting
    /// this variant returns an `EncodeFailed` warning and leaves the image untouched.
    Heif {
        /// HEIF quality (1–100, default 80).
        #[serde(default = "default_heif_quality")]
        quality: u8,
    },

    /// Output pure-vector SVG. Lossless. Raster sources are not re-encoded
    /// (a warning is emitted and the image bytes are left untouched).
    ///
    /// When the source is already SVG, the bytes are passed through the
    /// `usvg` sanitizer (strips external hrefs, JS event handlers, and
    /// `foreignObject` elements) when [`SvgOptions::sanitize`] is `true`.
    ///
    /// Requires the `svg` feature.
    #[cfg(feature = "svg")]
    Svg,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ImageOutputFormatWire {
    Native {},
    Png {},
    Jpeg {
        #[serde(default = "default_jpeg_quality")]
        quality: u8,
    },
    Webp {
        #[serde(default = "default_webp_quality")]
        quality: u8,
    },
    Heif {
        #[serde(default = "default_heif_quality")]
        quality: u8,
    },
    #[cfg(feature = "svg")]
    Svg {},
}

impl<'de> Deserialize<'de> for ImageOutputFormat {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Ok(match ImageOutputFormatWire::deserialize(deserializer)? {
            ImageOutputFormatWire::Native {} => Self::Native,
            ImageOutputFormatWire::Png {} => Self::Png,
            ImageOutputFormatWire::Jpeg { quality } => Self::Jpeg { quality },
            ImageOutputFormatWire::Webp { quality } => Self::Webp { quality },
            ImageOutputFormatWire::Heif { quality } => Self::Heif { quality },
            #[cfg(feature = "svg")]
            ImageOutputFormatWire::Svg {} => Self::Svg,
        })
    }
}

const fn default_jpeg_quality() -> u8 {
    85
}

const fn default_webp_quality() -> u8 {
    80
}

const fn default_heif_quality() -> u8 {
    80
}

/// SVG-specific configuration for the image-encode pipeline.
///
/// Applies when the source image is SVG or when the output format is set to
/// [`ImageOutputFormat::Svg`].  Available when the `svg` feature is active.
///
/// Used via [`ImageExtractionConfig::svg`].
#[cfg(feature = "svg")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SvgOptions {
    /// Run SVG bytes through `usvg` sanitization (strips external `href` attributes,
    /// JavaScript event handlers, and `foreignObject` elements) even when the
    /// output format is `Native`.  Defaults to `true`.
    pub sanitize: bool,

    /// Target DPI when rasterizing SVG to a pixel-based format (PNG, JPEG, WebP,
    /// HEIF).  The tree's viewBox is scaled by `render_dpi / 96.0` before the
    /// pixel buffer is allocated.  Defaults to `96.0` (1× CSS pixel density).
    pub render_dpi: f32,
}

#[cfg(feature = "svg")]
impl Default for SvgOptions {
    fn default() -> Self {
        Self {
            sanitize: true,
            render_dpi: 96.0,
        }
    }
}

/// Source kind for [`ExtractInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ExtractInputKind {
    /// Raw in-memory bytes.
    Bytes,
    /// A filesystem path, `file://` URI, or HTTP(S) URL.
    Uri,
}

/// Codec for [`ExtractInput::bytes`]: writes Base64, reads Base64 or the 1.x integer array.
///
/// alef picks the bindings' wire shape from the `base64` in this module's name. Both shapes go
/// straight to the visitor: an untagged enum would first buffer the whole document. ~keep
mod optional_base64_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::types::serde_helpers::base64_bytes;

    pub(super) fn serialize<S>(value: &Option<bytes::Bytes>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(bytes) => base64_bytes::serialize(bytes, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(super) fn deserialize<'de, D>(deserializer: D) -> Result<Option<bytes::Bytes>, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct InputBytes(#[serde(deserialize_with = "base64_bytes::deserialize")] bytes::Bytes);

        Ok(Option::<InputBytes>::deserialize(deserializer)?.map(|input| input.0))
    }
}

/// Unified extraction input for all public extraction entry points.
#[derive(Debug, Clone, Serialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ExtractInput {
    /// Source kind. `bytes` requires `bytes`; `uri` requires `uri`.
    pub kind: ExtractInputKind,
    /// Raw bytes for `kind = "bytes"`.
    ///
    /// In JSON this is a standard padded Base64 string. Deserialization also accepts
    /// the 1.x integer-array shape.
    #[serde(with = "optional_base64_bytes", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<String>, format = "byte"))]
    pub bytes: Option<bytes::Bytes>,
    /// Local path, `file://` URI, or HTTP(S) URL for `kind = "uri"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
    /// MIME type hint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Filename hint used for MIME detection and metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    /// Per-input extraction overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<serde_json::Value>))]
    pub config: Option<super::FileExtractionConfig>,
    /// Override `ExtractionConfig::use_layout_for_markdown` for this input.
    ///
    /// `None` inherits the containing batch or base configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_layout_for_markdown: Option<bool>,
    /// Extract up to this many physical pages (including blank pages) of a PDF input. Must be positive.
    ///
    /// `None` reads every page. URLs discovered while following the input are not limited.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_page_limit: Option<i64>,
}

impl<'de> Deserialize<'de> for ExtractInput {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        fn explicit_kind<'de, D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<ExtractInputKind>, D::Error> {
            // An omitted field defaults to None, but an explicit null is still invalid.
            ExtractInputKind::deserialize(deserializer).map(Some)
        }

        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields, rename = "ExtractInput")]
        struct WireInput {
            #[serde(deserialize_with = "explicit_kind")]
            kind: Option<ExtractInputKind>,
            #[serde(with = "optional_base64_bytes")]
            bytes: Option<bytes::Bytes>,
            uri: Option<String>,
            mime_type: Option<String>,
            filename: Option<String>,
            config: Option<super::FileExtractionConfig>,
            use_layout_for_markdown: Option<bool>,
            pdf_page_limit: Option<i64>,
        }

        let wire = WireInput::deserialize(deserializer)?;
        let kind = wire.kind.unwrap_or_else(|| {
            if wire.bytes.is_some() && wire.uri.is_none() {
                ExtractInputKind::Bytes
            } else {
                Self::default().kind
            }
        });
        Ok(Self {
            kind,
            bytes: wire.bytes,
            uri: wire.uri,
            mime_type: wire.mime_type,
            filename: wire.filename,
            config: wire.config,
            use_layout_for_markdown: wire.use_layout_for_markdown,
            pdf_page_limit: wire.pdf_page_limit,
        })
    }
}

impl Default for ExtractInput {
    fn default() -> Self {
        Self {
            kind: ExtractInputKind::Uri,
            bytes: None,
            uri: None,
            mime_type: None,
            filename: None,
            config: None,
            use_layout_for_markdown: None,
            pdf_page_limit: None,
        }
    }
}

impl ExtractInput {
    /// Build a bytes input with a MIME type and optional filename hint.
    pub fn from_bytes(bytes: impl Into<bytes::Bytes>, mime_type: impl Into<String>, filename: Option<String>) -> Self {
        Self {
            kind: ExtractInputKind::Bytes,
            bytes: Some(bytes.into()),
            mime_type: Some(mime_type.into()),
            filename,
            ..Default::default()
        }
    }

    /// Reconstruct an extraction input from metadata and out-of-band bytes for native bindings.
    ///
    /// # Errors
    ///
    /// Returns an error if the metadata is invalid or includes an inline byte payload.
    pub fn from_json_with_bytes(bytes: impl Into<bytes::Bytes>, metadata_json: String) -> crate::Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Metadata {
            #[serde(default = "bytes_kind")]
            kind: ExtractInputKind,
            bytes: Option<serde::de::IgnoredAny>,
            uri: Option<serde::de::IgnoredAny>,
            mime_type: Option<String>,
            filename: Option<String>,
            config: Option<super::FileExtractionConfig>,
            #[serde(default)]
            use_layout_for_markdown: Option<bool>,
            #[serde(default)]
            pdf_page_limit: Option<i64>,
        }

        fn bytes_kind() -> ExtractInputKind {
            ExtractInputKind::Bytes
        }

        let metadata: Metadata = serde_json::from_str(&metadata_json)
            .map_err(|error| crate::XbergError::serialization_with_source(error.to_string(), error))?;
        if metadata.kind != ExtractInputKind::Bytes {
            return Err(crate::XbergError::validation(
                "extract input metadata kind must be bytes",
            ));
        }
        if metadata.uri.is_some() {
            return Err(crate::XbergError::validation("extract input metadata must omit uri"));
        }
        if metadata.bytes.is_some() {
            return Err(crate::XbergError::validation("extract input metadata must omit bytes"));
        }
        Ok(Self {
            kind: ExtractInputKind::Bytes,
            bytes: Some(bytes.into()),
            uri: None,
            mime_type: metadata.mime_type,
            filename: metadata.filename,
            config: metadata.config,
            use_layout_for_markdown: metadata.use_layout_for_markdown,
            pdf_page_limit: metadata.pdf_page_limit,
        })
    }

    /// Build a URI input from a local path, `file://` URI, or HTTP(S) URL.
    pub fn from_uri(uri: impl Into<String>) -> Self {
        Self {
            kind: ExtractInputKind::Uri,
            uri: Some(uri.into()),
            ..Default::default()
        }
    }
}

/// The kind of failure an [`ExtractionErrorItem`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ExtractionErrorType {
    /// A file or stream could not be read or written.
    Io,
    /// The input could not be parsed.
    Parsing,
    /// OCR failed.
    Ocr,
    /// The input or configuration was invalid.
    Validation,
    /// A cache operation failed.
    Cache,
    /// Image processing failed.
    ImageProcessing,
    /// Serialization or deserialization failed.
    Serialization,
    /// A runtime dependency or model is missing.
    MissingDependency,
    /// A plugin failed.
    Plugin,
    /// A lock was poisoned by a panic.
    LockPoisoned,
    /// The format is not supported.
    UnsupportedFormat,
    /// Embedding generation failed.
    Embedding,
    /// Reranking failed.
    Reranking,
    /// Transcription failed.
    Transcription,
    /// A time limit expired.
    Timeout,
    /// The extraction was cancelled.
    Cancelled,
    /// A security limit was exceeded.
    Security,
    /// Any other failure.
    Other,
    /// A plugin registry was in use.
    RegistryBusy,
    /// The document is encrypted.
    Encrypted,
    /// The extraction runtime failed.
    AsyncRuntime,
    /// Model inference failed.
    Inference,
    /// OCR failed on every page.
    OcrAllPagesFailed,
    /// A network request failed.
    Network,
    /// The seed page of a crawl could not be loaded.
    Crawl,
    /// A streamed batch ended before every input was processed.
    BatchFailed,
    /// The server contained a panic; the original message is only in its log.
    InternalPanic,
}

impl ExtractionErrorType {
    /// The serialized, snake_case spelling.
    #[cfg_attr(alef, alef(skip))]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::Parsing => "parsing",
            Self::Ocr => "ocr",
            Self::Validation => "validation",
            Self::Cache => "cache",
            Self::ImageProcessing => "image_processing",
            Self::Serialization => "serialization",
            Self::MissingDependency => "missing_dependency",
            Self::Plugin => "plugin",
            Self::LockPoisoned => "lock_poisoned",
            Self::UnsupportedFormat => "unsupported_format",
            Self::Embedding => "embedding",
            Self::Reranking => "reranking",
            Self::Transcription => "transcription",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Security => "security",
            Self::Other => "other",
            Self::RegistryBusy => "registry_busy",
            Self::Encrypted => "encrypted",
            Self::AsyncRuntime => "async_runtime",
            Self::Inference => "inference",
            Self::OcrAllPagesFailed => "ocr_all_pages_failed",
            Self::Network => "network",
            Self::Crawl => "crawl",
            Self::BatchFailed => "batch_failed",
            Self::InternalPanic => "internal_panic",
        }
    }
}

impl std::fmt::Display for ExtractionErrorType {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl PartialEq<&str> for ExtractionErrorType {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl From<ExtractionErrorType> for serde_json::Value {
    fn from(error_type: ExtractionErrorType) -> Self {
        Self::String(error_type.as_str().to_string())
    }
}

/// Non-fatal per-input extraction error captured by [`ExtractionResult`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ExtractionErrorItem {
    /// Input index in the original request.
    pub index: usize,
    /// Stable numeric error code.
    pub code: u32,
    /// Stable snake_case error kind.
    pub error_type: ExtractionErrorType,
    /// Best-effort source identifier.
    pub source: String,
    /// Error message.
    pub message: String,
}

/// Summary for a unified extraction call.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ExtractionSummary {
    /// Number of inputs submitted by the caller.
    pub inputs: usize,
    /// Number of extraction results produced.
    pub results: usize,
    /// Number of per-input errors.
    pub errors: usize,
    /// Number of URI inputs that resolved to remote HTTP(S) URLs.
    pub remote_urls: usize,
    /// Number of HTML pages crawled or scraped.
    pub pages_crawled: usize,
    /// Number of downloaded non-HTML documents extracted from URLs.
    pub documents_downloaded: usize,
}

/// Unified extraction result envelope.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ExtractionResult {
    /// Extracted documents in discovery order.
    pub results: Vec<ExtractedDocument>,
    /// Non-fatal per-input errors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ExtractionErrorItem>,
    /// Aggregate counts for the operation.
    pub summary: ExtractionSummary,
    /// Final URLs reached after redirects during URL ingestion.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crawl_final_urls: Vec<String>,
    /// Total redirects followed while fetching or crawling URLs.
    #[serde(default, skip_serializing_if = "crate::core::config::extraction::types::is_zero")]
    pub crawl_redirect_count: usize,
    /// Unique normalized URLs discovered by crawls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub crawl_unique_normalized_urls: Vec<String>,
}

impl ExtractionResult {
    /// Build an output containing one successful result.
    pub fn single(result: ExtractedDocument) -> Self {
        Self {
            results: vec![result],
            summary: ExtractionSummary {
                inputs: 1,
                results: 1,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub(crate) fn refresh_counts(&mut self) {
        self.summary.results = self.results.len();
        self.summary.errors = self.errors.len();
    }
}

pub(crate) fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// URL extraction mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum UrlExtractionMode {
    /// Classify HTTP(S) resources after fetch.
    #[default]
    Auto,
    /// Treat the URI as a single remote document/page.
    Document,
    /// Crawl from the seed URI and extract discovered pages/documents.
    Crawl,
}

/// URL ingestion and crawl configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(default, deny_unknown_fields)]
pub struct UrlExtractionConfig {
    /// URL extraction mode.
    pub mode: UrlExtractionMode,
    /// Crawlberg crawl configuration used for HTTP(S) URL extraction.
    #[cfg(any(feature = "url-ingestion", feature = "url-config-types"))]
    #[cfg_attr(feature = "api", schema(value_type = serde_json::Value))]
    pub crawl: crawlberg::CrawlConfig,
    /// Optional regex filter for document-discovered URLs.
    pub document_url_pattern: Option<String>,
    /// Maximum URLs to follow per extraction result.
    pub max_document_urls_per_result: Option<u32>,
    /// Maximum URLs followed across the whole extraction call.
    pub max_total_urls: Option<u32>,
    /// Allow bare local filesystem path inputs.
    pub allow_local_file_inputs: bool,
    /// Allow local `file://` URI inputs.
    pub allow_file_uris: bool,
}

impl Default for UrlExtractionConfig {
    fn default() -> Self {
        Self {
            mode: UrlExtractionMode::Auto,
            #[cfg(any(feature = "url-ingestion", feature = "url-config-types"))]
            crawl: UrlExtractionConfig::default_xberg_crawl_config(),
            document_url_pattern: None,
            max_document_urls_per_result: Some(100),
            max_total_urls: Some(1_000),
            allow_local_file_inputs: true,
            allow_file_uris: true,
        }
    }
}

#[cfg(any(feature = "url-ingestion", feature = "url-config-types"))]
impl UrlExtractionConfig {
    /// Default [`Self::crawl`] policy.
    ///
    /// Public and on the type rather than a free private `fn` because generated bindings
    /// have to call it to reproduce the default, and a private one is out of their reach.
    pub fn default_xberg_crawl_config() -> crawlberg::CrawlConfig {
        crawlberg::CrawlConfig {
            max_depth: Some(1),
            max_pages: Some(100),
            max_concurrent: Some(10),
            respect_robots_txt: true,
            soft_http_errors: true,
            stay_on_domain: true,
            allow_subdomains: true,
            document_url_depth: Some(1),
            ..Default::default()
        }
    }
}

/// Per-page embedded PDF image policy for pages with a usable native text layer.
///
/// Applies only to embedded image extraction and output and the OCR of those extracted
/// images. Page rasters, layout and vision inputs, and pages without a usable native text
/// layer (scanned or image-only pages) keep their existing behavior.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
#[serde(rename_all = "snake_case")]
pub enum TextLayerImagePolicy {
    /// Extract embedded images on every page (default; existing behavior).
    #[default]
    Extract,
    /// Skip embedded image extraction, placeholders and image OCR on text-layer pages.
    Skip,
    /// Extract embedded images on text-layer pages downscaled to fit the configured bound.
    Downscale,
}

/// Image extraction configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "super::wire::ImageExtractionConfigWire")]
pub struct ImageExtractionConfig {
    /// Extract images from documents
    #[serde(default = "default_true")]
    pub extract_images: bool,

    /// Target DPI for image normalization. `None` leaves it unset: 300.
    #[serde(default)]
    pub target_dpi: Option<i32>,

    /// Maximum dimension for images (width or height). `None` leaves it unset: 4096.
    #[serde(default)]
    pub max_image_dimension: Option<u32>,

    /// Whether to inject image reference placeholders into markdown output.
    /// When `true` (default), image references like `![Image 1](embedded:p1_i0)`
    /// are appended to the markdown. Set to `false` to extract images as data
    /// without polluting the markdown output.
    #[serde(default = "default_true")]
    pub inject_placeholders: bool,

    /// Automatically adjust DPI based on image content. `None` leaves it unset: `true`.
    #[serde(default)]
    pub auto_adjust_dpi: Option<bool>,

    /// Minimum DPI threshold. `None` leaves it unset: 72.
    #[serde(default)]
    pub min_dpi: Option<i32>,

    /// Maximum DPI threshold. `None` leaves it unset: 600.
    #[serde(default)]
    pub max_dpi: Option<i32>,

    /// Maximum number of image objects to extract per PDF page.
    ///
    /// Some PDFs (e.g. technical diagrams stored as thousands of raster fragments)
    /// can trigger extremely long or indefinite extraction times when every image
    /// object on a dense page is decoded individually via the PDF extractor. Setting this
    /// limit causes xberg to stop collecting individual images once the count
    /// per page reaches the cap and emit a warning instead.
    ///
    /// `None` (default) means no limit — all images are extracted.
    #[serde(default)]
    pub max_images_per_page: Option<u32>,

    /// When `true`, extracted images are classified by kind and grouped
    /// into clusters where they appear to belong to one figure.
    /// Defaults to `false` — opt in explicitly to avoid unexpected ML overhead.
    #[serde(default)]
    pub classify: bool,

    /// When `true`, full-page renders produced during OCR preprocessing are captured
    /// and returned as `ImageKind::PageRaster` entries in `ExtractedDocument.images`.
    ///
    /// **PDF + OCR only.** No rasters are captured for non-PDF inputs or when the
    /// document-level OCR bypass is active (whole-document backend). When OCR is
    /// enabled and this flag is set but the active backend skips per-page rendering,
    /// a `ProcessingWarning` is emitted in `ExtractedDocument.processing_warnings`.
    ///
    /// Defaults to `false`. Enable when downstream consumers need page thumbnails
    /// (e.g. citation previews, visual grounding).
    #[serde(default)]
    pub include_page_rasters: bool,

    /// Run OCR on extracted images and include the recognized text in the document content.
    ///
    /// When `true` (default) and `ExtractionConfig.ocr` is configured, extracted images
    /// are processed with the configured OCR backend. Set to `false` to extract images
    /// without OCR processing, even when OCR is enabled.
    #[serde(default = "default_true")]
    pub run_ocr_on_images: bool,

    /// When `true`, image OCR results are rendered as plain text without the
    /// `![...](...)` markdown placeholder. Only takes effect when `run_ocr_on_images`
    /// is also `true`.
    #[serde(default)]
    pub ocr_text_only: bool,

    /// Append the OCR text of an image after its placeholder in Markdown and HTML output.
    ///
    /// When `true` (default), the text that `run_ocr_on_images` recognizes follows the
    /// placeholder. Set to `false` to show the placeholder alone. Plain, Djot, JSON and DocTags
    /// output hold the text of an image element with either value. An image that the document
    /// only references inline, inside a paragraph, gets the text in any format only when this is
    /// `true`. Has no effect when `ocr_text_only` is `true`.
    #[serde(default = "default_true")]
    pub append_ocr_text: bool,

    /// Target format for re-encoding extracted images.
    ///
    /// When set to anything other than `Native`, each extracted image is
    /// re-encoded to the requested format before being returned. This lets
    /// callers receive uniform output without duplicating encode logic
    /// downstream.
    ///
    /// Defaults to `Native` — no re-encode pass is performed and
    /// `ExtractedImage.format` reflects the source extractor's output.
    #[serde(default)]
    pub output_format: ImageOutputFormat,

    /// SVG-specific knobs for the image-encode pipeline.
    ///
    /// Controls sanitization and rasterization DPI when the source or output
    /// format is SVG.  Only available when the `svg` feature is active.
    #[cfg(feature = "svg")]
    #[serde(default)]
    pub svg: SvgOptions,

    /// Per-page policy for embedded PDF images on pages whose native text layer is usable.
    ///
    /// A page without a usable native text layer (a scanned, garbled, implausible or forced-OCR
    /// page) keeps the existing extraction behavior so its images remain available to OCR,
    /// regardless of this setting. The policy only governs embedded image extraction/output and
    /// the OCR of those extracted images; page rasters and layout/vision inputs are never skipped.
    ///
    /// Added after the existing fields so the Rust struct and generated record/struct layouts
    /// append it. Generated positional constructors that group non-optional fields first may place
    /// it before optional fields; pass optional arguments by keyword in those languages.
    /// Defaults to [`TextLayerImagePolicy::Extract`] — existing behavior is unchanged.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
    pub text_layer_image_policy: TextLayerImagePolicy,

    /// Maximum width or height in pixels for embedded PDF images extracted from pages with a
    /// usable native text layer when [`text_layer_image_policy`](Self::text_layer_image_policy)
    /// is [`TextLayerImagePolicy::Downscale`].
    ///
    /// When `None`, `max_image_dimension` is used when set, otherwise the default 4096 px bound.
    /// Must be greater than zero.
    #[serde(default)]
    #[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
    pub text_layer_max_image_dimension: Option<u32>,

    /// Override `run_ocr_on_images` for archive members of each MIME type.
    ///
    /// Keys are resolved MIME types, including registered aliases or custom types.
    /// Unnamed types inherit the enclosing request's setting, including in nested archives.
    /// A disabled PDF member also skips explicit inline-image OCR.
    /// Other OCR gates still apply. Keys must be concrete MIME types without parameters.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    #[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
    pub archive_member_image_ocr: HashMap<String, bool>,
}

/// Intensity level for the token-reduction pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ReductionLevel {
    /// No reduction applied; text is returned as-is.
    #[default]
    Off = 0,
    /// Tidy whitespace and repeated punctuation and remove HTML comments; no words are removed.
    Light = 1,
    /// `Light`, plus stopword removal.
    Moderate = 2,
    /// `Moderate`, plus removal of further words judged by length and repetition and, in a text
    /// of more than two sentences, of the lower scoring sentences.
    Aggressive = 3,
    /// Gives the same output as `Aggressive`.
    Maximum = 4,
}

impl From<&str> for ReductionLevel {
    fn from(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "off" => ReductionLevel::Off,
            "light" => ReductionLevel::Light,
            "moderate" => ReductionLevel::Moderate,
            "aggressive" => ReductionLevel::Aggressive,
            "maximum" => ReductionLevel::Maximum,
            _ => ReductionLevel::Moderate,
        }
    }
}

/// Token reduction configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenReductionOptions {
    /// Reduction intensity. Default: `off`.
    #[serde(default)]
    pub mode: ReductionLevel,

    /// Preserve important words (capitalized, technical terms)
    #[serde(default = "default_true")]
    pub preserve_important_words: bool,
}

/// Language detection configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageDetectionConfig {
    /// Enable language detection
    #[serde(default = "default_true")]
    pub enabled: bool,

    /// Minimum confidence threshold (0.0-1.0)
    #[serde(default = "default_confidence")]
    pub min_confidence: f64,

    /// Detect multiple languages in the document
    #[serde(default)]
    pub detect_multiple: bool,
}

/// Normalize a concrete MIME key using the same aliases as member detection.
pub(crate) fn canonical_archive_image_ocr_mime(key: &str) -> crate::Result<String> {
    let parsed = key.trim().parse::<mime::Mime>().map_err(|_| {
        crate::XbergError::validation("archive_member_image_ocr keys must be concrete MIME types".to_string())
    })?;
    if parsed.essence_str().contains('*') || parsed.params().next().is_some() {
        return Err(crate::XbergError::validation(
            "archive_member_image_ocr keys must be concrete MIME types without parameters".to_string(),
        ));
    }
    let essence = parsed.essence_str().to_ascii_lowercase();
    Ok(crate::core::mime::canonical_mime_type(&essence)
        .unwrap_or(&essence)
        .to_string())
}

/// Reject conflicting aliases even when the configuration was constructed in Rust.
pub(crate) fn normalize_archive_image_ocr_rules(rules: &HashMap<String, bool>) -> crate::Result<HashMap<String, bool>> {
    let mut normalized = HashMap::new();
    for (key, &value) in rules {
        let canonical = canonical_archive_image_ocr_mime(key)?;
        if normalized
            .insert(canonical, value)
            .is_some_and(|previous| previous != value)
        {
            return Err(crate::XbergError::validation(
                "archive_member_image_ocr contains conflicting MIME aliases".to_string(),
            ));
        }
    }
    Ok(normalized)
}

impl ImageExtractionConfig {
    /// Bound applied to embedded images on text-layer pages when the policy is `downscale`.
    ///
    /// A text-layer-specific bound wins; otherwise the existing `max_image_dimension` bound is
    /// used, falling back to its documented default of 4096 pixels.
    #[cfg(any(test, feature = "pdf"))]
    pub(crate) fn effective_text_layer_max_image_dimension(&self) -> u32 {
        self.text_layer_max_image_dimension
            .filter(|&value| value > 0)
            .or_else(|| self.max_image_dimension.filter(|&value| value > 0))
            .unwrap_or(4096)
    }
}

impl Default for ImageExtractionConfig {
    fn default() -> Self {
        Self {
            extract_images: true,
            target_dpi: None,
            max_image_dimension: None,
            inject_placeholders: true,
            auto_adjust_dpi: None,
            min_dpi: None,
            max_dpi: None,
            max_images_per_page: None,
            classify: false,
            include_page_rasters: false,
            run_ocr_on_images: true,
            ocr_text_only: false,
            append_ocr_text: true,
            output_format: ImageOutputFormat::Native,
            #[cfg(feature = "svg")]
            svg: SvgOptions::default(),
            text_layer_image_policy: TextLayerImagePolicy::Extract,
            text_layer_max_image_dimension: None,
            archive_member_image_ocr: HashMap::new(),
        }
    }
}

impl Default for TokenReductionOptions {
    fn default() -> Self {
        Self {
            mode: ReductionLevel::default(),
            preserve_important_words: true,
        }
    }
}

impl Default for LanguageDetectionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_confidence: 0.8,
            detect_multiple: false,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_confidence() -> f64 {
    0.8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_extraction_error_type_keeps_its_wire_spelling() {
        let cases = [
            (ExtractionErrorType::Io, "io"),
            (ExtractionErrorType::Parsing, "parsing"),
            (ExtractionErrorType::Ocr, "ocr"),
            (ExtractionErrorType::Validation, "validation"),
            (ExtractionErrorType::Cache, "cache"),
            (ExtractionErrorType::ImageProcessing, "image_processing"),
            (ExtractionErrorType::Serialization, "serialization"),
            (ExtractionErrorType::MissingDependency, "missing_dependency"),
            (ExtractionErrorType::Plugin, "plugin"),
            (ExtractionErrorType::LockPoisoned, "lock_poisoned"),
            (ExtractionErrorType::UnsupportedFormat, "unsupported_format"),
            (ExtractionErrorType::Embedding, "embedding"),
            (ExtractionErrorType::Reranking, "reranking"),
            (ExtractionErrorType::Transcription, "transcription"),
            (ExtractionErrorType::Timeout, "timeout"),
            (ExtractionErrorType::Cancelled, "cancelled"),
            (ExtractionErrorType::Security, "security"),
            (ExtractionErrorType::Other, "other"),
            (ExtractionErrorType::RegistryBusy, "registry_busy"),
            (ExtractionErrorType::Encrypted, "encrypted"),
            (ExtractionErrorType::AsyncRuntime, "async_runtime"),
            (ExtractionErrorType::Inference, "inference"),
            (ExtractionErrorType::OcrAllPagesFailed, "ocr_all_pages_failed"),
            (ExtractionErrorType::Network, "network"),
            (ExtractionErrorType::Crawl, "crawl"),
            (ExtractionErrorType::BatchFailed, "batch_failed"),
            (ExtractionErrorType::InternalPanic, "internal_panic"),
        ];
        for (error_type, wire) in cases {
            let json = serde_json::to_value(error_type).expect("serializes");
            assert_eq!(json, serde_json::Value::String(wire.to_string()));
            assert_eq!(error_type.as_str(), wire);
            let parsed: ExtractionErrorType = serde_json::from_value(json).expect("deserializes");
            assert_eq!(parsed, error_type);
        }
    }
    use bytes::Bytes;

    #[test]
    fn should_keep_every_reduction_level_spelling() {
        for (name, level) in [
            ("off", ReductionLevel::Off),
            ("light", ReductionLevel::Light),
            ("moderate", ReductionLevel::Moderate),
            ("aggressive", ReductionLevel::Aggressive),
            ("maximum", ReductionLevel::Maximum),
        ] {
            let options: TokenReductionOptions =
                serde_json::from_value(serde_json::json!({ "mode": name })).expect(name);
            assert_eq!(options.mode, level);
            assert_eq!(serde_json::to_value(level).expect(name), name);
        }
        assert!(serde_json::from_str::<TokenReductionOptions>(r#"{"mode":"Moderate"}"#).is_err());
        assert_eq!(
            serde_json::to_value(TokenReductionOptions::default()).expect("the default serializes"),
            serde_json::json!({ "mode": "off", "preserve_important_words": true })
        );
    }

    #[test]
    fn test_image_extraction_config_default_booleans() {
        let cfg = ImageExtractionConfig::default();
        assert!(cfg.extract_images, "extract_images must default to true");
        assert!(cfg.inject_placeholders, "inject_placeholders must default to true");
        assert!(!cfg.classify, "classify must default to false (#1116)");
        assert_eq!(cfg.auto_adjust_dpi, None);
        assert_eq!(cfg.target_dpi, None);
        assert_eq!(cfg.max_image_dimension, None);
        assert_eq!(cfg.min_dpi, None);
        assert_eq!(cfg.max_dpi, None);
    }

    #[test]
    fn test_image_extraction_config_defaults() {
        let cfg = ImageExtractionConfig::default();
        assert!(cfg.run_ocr_on_images, "run_ocr_on_images must default to true");
    }

    #[test]
    fn test_image_extraction_config_explicit_false_disables_placeholders() {
        let cfg = ImageExtractionConfig {
            inject_placeholders: false,
            ..ImageExtractionConfig::default()
        };
        assert!(!cfg.inject_placeholders);
        assert!(cfg.extract_images);
    }

    #[test]
    fn test_image_extraction_config_explicit_false_disables_classify() {
        let cfg = ImageExtractionConfig {
            classify: false,
            ..ImageExtractionConfig::default()
        };
        assert!(!cfg.classify);
        assert!(cfg.extract_images);
    }

    #[test]
    fn test_image_extraction_config_absent_json_fields_get_canonical_defaults() {
        let json = r#"{"extract_images": true}"#;
        let cfg: ImageExtractionConfig = serde_json::from_str(json).unwrap();
        assert!(
            cfg.inject_placeholders,
            "absent inject_placeholders must deserialize to true"
        );
        assert_eq!(cfg.auto_adjust_dpi, None);
        assert_eq!(cfg.target_dpi, None);
    }

    #[test]
    fn test_image_extraction_config_dpi_fields_keep_an_explicit_default_value() {
        let cfg: ImageExtractionConfig =
            serde_json::from_str(r#"{"target_dpi": 300, "auto_adjust_dpi": true}"#).unwrap();
        assert_eq!(cfg.target_dpi, Some(300));
        assert_eq!(cfg.auto_adjust_dpi, Some(true));
        assert_eq!(cfg.max_dpi, None);
    }

    #[test]
    fn test_max_images_per_page_defaults_none() {
        let config = ImageExtractionConfig::default();
        assert_eq!(config.max_images_per_page, None);
    }

    #[test]
    fn test_max_images_per_page_serializes_as_null_when_none() {
        let config = ImageExtractionConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        assert!(json.contains("\"max_images_per_page\":null"));
    }

    #[test]
    fn test_max_images_per_page_roundtrips_via_json() {
        let config = ImageExtractionConfig {
            max_images_per_page: Some(50),
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let back: ImageExtractionConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.max_images_per_page, Some(50));
    }

    /// Regression test for issue #766: missing field in JSON must not break
    /// deserialization (backwards-compat — existing configs without this key
    /// must still deserialize cleanly).
    #[test]
    fn test_max_images_per_page_absent_in_json_deserializes_as_none() {
        let json = r#"{"extract_images":true,"target_dpi":300,"max_image_dimension":4096,
                       "inject_placeholders":true,"auto_adjust_dpi":true,
                       "min_dpi":72,"max_dpi":600}"#;
        let config: ImageExtractionConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.max_images_per_page, None);
    }

    #[test]
    fn test_include_page_rasters_defaults_false() {
        let config = ImageExtractionConfig::default();
        assert!(
            !config.include_page_rasters,
            "include_page_rasters must default to false"
        );
    }

    #[test]
    fn test_include_page_rasters_absent_in_json_deserializes_as_false() {
        let json = r#"{"extract_images":true,"target_dpi":300,"max_image_dimension":4096,
                       "inject_placeholders":true,"auto_adjust_dpi":true,
                       "min_dpi":72,"max_dpi":600}"#;
        let config: ImageExtractionConfig = serde_json::from_str(json).unwrap();
        assert!(
            !config.include_page_rasters,
            "absent include_page_rasters must deserialize to false (backward compat)"
        );
    }

    #[test]
    fn test_include_page_rasters_roundtrips_via_json() {
        let config = ImageExtractionConfig {
            include_page_rasters: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let back: ImageExtractionConfig = serde_json::from_str(&json).unwrap();
        assert!(back.include_page_rasters);
    }

    #[test]
    fn test_text_layer_image_policy_defaults_to_extract() {
        let config = ImageExtractionConfig::default();
        assert_eq!(config.text_layer_image_policy, TextLayerImagePolicy::Extract);
        assert_eq!(config.text_layer_max_image_dimension, None);
        assert_eq!(
            config.effective_text_layer_max_image_dimension(),
            4096,
            "the default downscale bound falls back to the documented max_image_dimension default"
        );
    }

    #[test]
    fn test_text_layer_image_policy_roundtrips_and_is_snake_case() {
        for (policy, wire) in [
            (TextLayerImagePolicy::Extract, "extract"),
            (TextLayerImagePolicy::Skip, "skip"),
            (TextLayerImagePolicy::Downscale, "downscale"),
        ] {
            let config = ImageExtractionConfig {
                text_layer_image_policy: policy,
                text_layer_max_image_dimension: Some(512),
                ..Default::default()
            };
            let json = serde_json::to_value(&config).unwrap();
            assert_eq!(json.get("text_layer_image_policy").and_then(|v| v.as_str()), Some(wire));
            assert_eq!(
                json.get("text_layer_max_image_dimension").and_then(|v| v.as_u64()),
                Some(512)
            );
            let back: ImageExtractionConfig = serde_json::from_value(json).unwrap();
            assert_eq!(back.text_layer_image_policy, policy);
            assert_eq!(back.text_layer_max_image_dimension, Some(512));
        }
    }

    #[test]
    fn test_text_layer_image_policy_rejects_unknown_value() {
        let error = serde_json::from_str::<ImageExtractionConfig>(
            r#"{"extract_images":true,"text_layer_image_policy":"delete"}"#,
        )
        .expect_err("unknown policy values must be rejected");
        let message = error.to_string();
        assert!(message.contains("delete"), "{message}");
        assert!(
            message.contains("extract") && message.contains("skip") && message.contains("downscale"),
            "{message}"
        );
    }

    #[test]
    fn test_text_layer_image_policy_fields_are_optional_for_backwards_compat() {
        let config: ImageExtractionConfig = serde_json::from_str(r#"{"extract_images":true}"#).unwrap();
        assert_eq!(config.text_layer_image_policy, TextLayerImagePolicy::Extract);
        assert_eq!(config.text_layer_max_image_dimension, None);
    }

    #[test]
    fn test_text_layer_max_image_dimension_falls_back_to_max_image_dimension() {
        let config = ImageExtractionConfig {
            max_image_dimension: Some(2048),
            ..Default::default()
        };
        assert_eq!(config.effective_text_layer_max_image_dimension(), 2048);
        let explicit = ImageExtractionConfig {
            max_image_dimension: Some(2048),
            text_layer_max_image_dimension: Some(512),
            ..Default::default()
        };
        assert_eq!(explicit.effective_text_layer_max_image_dimension(), 512);
    }

    #[test]
    fn test_effective_text_layer_max_image_dimension_ignores_zero_bounds() {
        let zero_max = ImageExtractionConfig {
            max_image_dimension: Some(0),
            ..Default::default()
        };
        assert_eq!(zero_max.effective_text_layer_max_image_dimension(), 4096);
        assert!(serde_json::from_str::<ImageExtractionConfig>(r#"{"max_image_dimension":-20}"#).is_err());
        let zero_text_layer = ImageExtractionConfig {
            text_layer_max_image_dimension: Some(0),
            max_image_dimension: Some(2048),
            ..Default::default()
        };
        assert_eq!(zero_text_layer.effective_text_layer_max_image_dimension(), 2048);
    }

    #[test]
    fn test_image_output_format_default_is_native() {
        assert_eq!(ImageOutputFormat::default(), ImageOutputFormat::Native);
    }

    #[test]
    fn test_image_extraction_config_default_output_format_is_native() {
        let cfg = ImageExtractionConfig::default();
        assert_eq!(cfg.output_format, ImageOutputFormat::Native);
    }

    #[test]
    fn test_image_extraction_config_empty_json_gives_native_output_format() {
        let cfg: ImageExtractionConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.output_format, ImageOutputFormat::Native);
    }

    #[test]
    fn test_image_extraction_config_ignores_removed_include_data_base64_key() {
        let cfg: ImageExtractionConfig =
            serde_json::from_str(r#"{"extract_images":true,"include_data_base64":true,"run_ocr_on_images":false}"#)
                .unwrap();
        assert!(cfg.extract_images);
        assert!(!cfg.run_ocr_on_images);
        let json = serde_json::to_value(&cfg).unwrap();
        assert!(json.get("include_data_base64").is_none(), "{json}");
    }

    #[test]
    fn test_output_format_native_roundtrips_via_json() {
        let fmt = ImageOutputFormat::Native;
        let json = serde_json::to_string(&fmt).unwrap();
        assert_eq!(json, r#"{"type":"native"}"#);
        let back: ImageOutputFormat = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ImageOutputFormat::Native);
    }

    #[test]
    fn test_output_format_png_roundtrips_via_json() {
        let fmt = ImageOutputFormat::Png;
        let json = serde_json::to_string(&fmt).unwrap();
        assert_eq!(json, r#"{"type":"png"}"#);
        let back: ImageOutputFormat = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ImageOutputFormat::Png);
    }

    #[test]
    fn test_output_format_jpeg_roundtrips_via_json() {
        let fmt = ImageOutputFormat::Jpeg { quality: 90 };
        let json = serde_json::to_string(&fmt).unwrap();
        let back: ImageOutputFormat = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ImageOutputFormat::Jpeg { quality: 90 });
    }

    #[test]
    fn test_output_format_jpeg_default_quality_applied_when_field_absent() {
        let json = r#"{"type":"jpeg"}"#;
        let fmt: ImageOutputFormat = serde_json::from_str(json).unwrap();
        assert_eq!(fmt, ImageOutputFormat::Jpeg { quality: 85 });
    }

    #[test]
    fn test_output_format_webp_roundtrips_via_json() {
        let fmt = ImageOutputFormat::Webp { quality: 75 };
        let json = serde_json::to_string(&fmt).unwrap();
        let back: ImageOutputFormat = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ImageOutputFormat::Webp { quality: 75 });
    }

    #[test]
    fn test_output_format_webp_default_quality_applied_when_field_absent() {
        let json = r#"{"type":"webp"}"#;
        let fmt: ImageOutputFormat = serde_json::from_str(json).unwrap();
        assert_eq!(fmt, ImageOutputFormat::Webp { quality: 80 });
    }

    #[test]
    fn test_output_format_webp_wire_value_is_lowercase_webp() {
        let fmt = ImageOutputFormat::Webp { quality: 80 };
        let json = serde_json::to_string(&fmt).unwrap();
        assert_eq!(json, r#"{"type":"webp","quality":80}"#);
    }

    #[cfg(feature = "heic")]
    #[test]
    fn test_output_format_heif_roundtrips_via_json() {
        let fmt = ImageOutputFormat::Heif { quality: 70 };
        let json = serde_json::to_string(&fmt).unwrap();
        let back: ImageOutputFormat = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ImageOutputFormat::Heif { quality: 70 });
    }

    #[cfg(feature = "heic")]
    #[test]
    fn test_output_format_heif_default_quality_applied_when_field_absent() {
        let json = r#"{"type":"heif"}"#;
        let fmt: ImageOutputFormat = serde_json::from_str(json).unwrap();
        assert_eq!(fmt, ImageOutputFormat::Heif { quality: 80 });
    }

    #[test]
    fn test_output_format_in_image_extraction_config_roundtrips_via_json() {
        let config = ImageExtractionConfig {
            output_format: ImageOutputFormat::Jpeg { quality: 92 },
            ..Default::default()
        };
        let json = serde_json::to_string(&config).unwrap();
        let back: ImageExtractionConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.output_format, ImageOutputFormat::Jpeg { quality: 92 });
    }

    #[test]
    fn image_output_format_rejects_unknown_fields_for_every_variant_shape() {
        for json in [
            r#"{"type":"native","unexpected_quality":90}"#,
            r#"{"type":"jpeg","quality":90,"unexpected_quality":90}"#,
        ] {
            assert!(
                serde_json::from_str::<ImageOutputFormat>(json).is_err(),
                "unknown field must be rejected: {json}"
            );
        }
    }
    #[test]
    fn extract_input_from_bytes_accepts_vec_slice_and_bytes() {
        let vec_input = ExtractInput::from_bytes(b"vec".to_vec(), "text/plain", Some("v.txt".into()));
        let slice_input = ExtractInput::from_bytes(b"slice".as_slice(), "text/plain", None);
        let shared = Bytes::from_static(b"shared");
        let bytes_input = ExtractInput::from_bytes(shared.clone(), "text/plain", None);

        assert_eq!(vec_input.bytes.as_deref(), Some(b"vec".as_slice()));
        assert_eq!(slice_input.bytes.as_deref(), Some(b"slice".as_slice()));
        assert_eq!(bytes_input.bytes.as_deref(), Some(b"shared".as_slice()));
    }

    #[test]
    fn extract_input_bytes_serialize_as_base64_and_read_the_1x_int_array() {
        let input = ExtractInput {
            config: Some(super::super::FileExtractionConfig {
                ocr_mode: Some(crate::core::config::OcrMode::Force),
                ..Default::default()
            }),
            use_layout_for_markdown: Some(true),
            ..ExtractInput::from_bytes(vec![0, 1, 255], "application/octet-stream", Some("f.bin".into()))
        };

        let encoded = serde_json::to_value(&input).expect("ExtractInput serializes");
        assert_eq!(encoded.get("bytes"), Some(&serde_json::json!("AAH/")));
        assert_eq!(encoded.get("use_layout_for_markdown"), Some(&serde_json::json!(true)));

        let decoded: ExtractInput = serde_json::from_value(encoded).expect("ExtractInput round-trips");
        assert_eq!(decoded.bytes.as_deref(), Some([0, 1, 255].as_slice()));
        assert_eq!(decoded.use_layout_for_markdown, Some(true));
        assert!(decoded.config.and_then(|config| config.ocr_mode).is_some());

        let legacy: ExtractInput = serde_json::from_value(serde_json::json!({
            "kind": "bytes",
            "bytes": [1, 2, 3],
            "mime_type": "text/plain",
            "config": {"ocr_mode": {"mode": "force"}},
            "use_layout_for_markdown": false
        }))
        .expect("1.x integer-array bytes input parses");
        assert_eq!(legacy.bytes.as_deref(), Some([1, 2, 3].as_slice()));
        assert_eq!(legacy.use_layout_for_markdown, Some(false));
        assert!(legacy.config.and_then(|config| config.ocr_mode).is_some());

        let base64: ExtractInput = serde_json::from_value(serde_json::json!({
            "kind": "bytes",
            "bytes": "AQID",
            "mime_type": "text/plain"
        }))
        .expect("base64 bytes input parses");
        assert_eq!(base64.bytes.as_deref(), Some([1, 2, 3].as_slice()));

        assert!(
            serde_json::from_value::<ExtractInput>(serde_json::json!({
                "kind": "bytes",
                "bytes": "***not-base64***"
            }))
            .is_err(),
            "invalid base64 must be rejected"
        );
    }

    #[test]
    fn should_reject_unknown_extract_input_key() {
        let error = serde_json::from_value::<ExtractInput>(serde_json::json!({
            "kind": "uri",
            "uri": "a.pdf",
            "mime": "application/pdf"
        }))
        .expect_err("an unknown key must be rejected");

        assert!(error.to_string().contains("unknown field `mime`"), "{error}");
    }

    #[test]
    fn should_accept_every_extract_input_key() {
        let input: ExtractInput = serde_json::from_value(serde_json::json!({
            "kind": "uri",
            "bytes": "AQID",
            "uri": "a.pdf",
            "mime_type": "application/pdf",
            "filename": "a.pdf",
            "config": {},
            "use_layout_for_markdown": true,
            "pdf_page_limit": 2
        }))
        .expect("every known key parses");

        assert_eq!(input.kind, ExtractInputKind::Uri);
        assert_eq!(input.bytes.as_deref(), Some([1, 2, 3].as_slice()));
        assert_eq!(input.uri.as_deref(), Some("a.pdf"));
        assert_eq!(input.mime_type.as_deref(), Some("application/pdf"));
        assert_eq!(input.filename.as_deref(), Some("a.pdf"));
        assert!(input.config.is_some());
        assert_eq!(input.use_layout_for_markdown, Some(true));
        assert_eq!(input.pdf_page_limit, Some(2));
    }

    #[test]
    fn should_infer_bytes_kind_for_inline_batch_inputs_without_kind_or_uri() {
        let inputs: Vec<ExtractInput> =
            serde_json::from_str(r#"[{"bytes":"AQID"},{"bytes":""},{"bytes":[]}]"#).unwrap();

        for (input, expected) in inputs.iter().zip([&[1, 2, 3][..], &[], &[]]) {
            assert_eq!(input.kind, ExtractInputKind::Bytes);
            assert_eq!(input.bytes.as_deref(), Some(expected));
            assert_eq!(serde_json::to_value(input).unwrap()["kind"], "bytes");
        }
    }

    #[test]
    fn should_preserve_explicit_extract_input_kind_and_uri_default() {
        for (json, kind) in [
            (r#"{}"#, ExtractInputKind::Uri),
            (r#"{"bytes":null}"#, ExtractInputKind::Uri),
            (r#"{"bytes":"AQID","uri":"a.pdf"}"#, ExtractInputKind::Uri),
            (r#"{"kind":"uri","bytes":"AQID"}"#, ExtractInputKind::Uri),
            (r#"{"kind":"bytes","uri":"a.pdf"}"#, ExtractInputKind::Bytes),
        ] {
            let input: ExtractInput = serde_json::from_str(json).unwrap();
            assert_eq!(input.kind, kind, "{json}");
        }
        for json in [r#"{"kind":null,"bytes":"AQID"}"#, r#"{"kind":"invalid"}"#] {
            assert!(serde_json::from_str::<ExtractInput>(json).is_err(), "{json}");
        }
        assert_eq!(ExtractInput::default().kind, ExtractInputKind::Uri);
    }

    #[test]
    fn should_reject_unknown_key_in_bytes_metadata() {
        let error = ExtractInput::from_json_with_bytes(
            b"payload".to_vec(),
            r#"{"kind":"bytes","mime":"text/plain"}"#.to_string(),
        )
        .expect_err("an unknown metadata key must be rejected");

        assert!(error.to_string().contains("unknown field `mime`"), "{error}");
    }

    #[test]
    fn extract_input_omitted_layout_option_stays_omitted_on_serialize() {
        let input = ExtractInput::from_bytes(b"fixture".to_vec(), "text/plain", None);
        assert_eq!(input.use_layout_for_markdown, None);
        let encoded = serde_json::to_value(&input).expect("ExtractInput serializes");
        assert!(encoded.get("use_layout_for_markdown").is_none());
        let decoded: ExtractInput = serde_json::from_value(encoded).expect("ExtractInput round-trips");
        assert_eq!(decoded.use_layout_for_markdown, None);
    }

    #[test]
    fn extract_input_from_json_with_bytes_reads_layout_and_config() {
        let input = ExtractInput::from_json_with_bytes(
            b"payload".to_vec(),
            r#"{"kind":"bytes","filename":"p.txt","mime_type":"text/plain","use_layout_for_markdown":true,"config":{"ocr_mode":{"mode":"force"}}}"#.to_string(),
        )
        .expect("metadata with layout and config parses");
        assert_eq!(input.bytes.as_deref(), Some(b"payload".as_slice()));
        assert_eq!(input.filename.as_deref(), Some("p.txt"));
        assert_eq!(input.use_layout_for_markdown, Some(true));
        assert!(input.config.and_then(|config| config.ocr_mode).is_some());

        let from_vec = ExtractInput::from_json_with_bytes(b"payload".to_vec(), r#"{"kind":"bytes"}"#.to_string())
            .expect("Vec<u8> metadata parses");
        assert_eq!(from_vec.bytes.as_deref(), Some(b"payload".as_slice()));
        assert_eq!(from_vec.use_layout_for_markdown, None);
    }

    #[test]
    fn extract_input_bytes_accept_an_integer_array_a_base64_string_and_null() {
        let cases: [(&str, Option<&[u8]>); 4] = [
            (r#"{"kind":"bytes","bytes":[0,104,105,255]}"#, Some(&[0, 104, 105, 255])),
            (r#"{"kind":"bytes","bytes":"AGhp/w=="}"#, Some(&[0, 104, 105, 255])),
            (r#"{"kind":"bytes","bytes":null}"#, None),
            (r#"{"kind":"bytes"}"#, None),
        ];
        for (json, expected) in cases {
            let input: ExtractInput = serde_json::from_str(json).expect("deserializes");
            assert_eq!(input.bytes.as_deref(), expected, "{json}");
        }
    }

    #[test]
    fn extract_input_without_bytes_omits_every_unset_key() {
        let encoded = serde_json::to_value(ExtractInput::from_uri("a.pdf")).expect("ExtractInput serializes");
        assert_eq!(encoded, serde_json::json!({"kind": "uri", "uri": "a.pdf"}));
    }

    #[test]
    fn extract_input_bytes_errors_come_from_the_byte_visitor() {
        let out_of_range = serde_json::from_str::<ExtractInput>(r#"{"kind":"bytes","bytes":[256]}"#)
            .expect_err("256 is not a byte")
            .to_string();
        assert!(
            out_of_range.starts_with("invalid value: integer `256`, expected u8"),
            "{out_of_range}"
        );

        let not_base64 = serde_json::from_str::<ExtractInput>(r#"{"kind":"bytes","bytes":"!"}"#)
            .expect_err("not Base64")
            .to_string();
        assert!(not_base64.starts_with("invalid Base64 byte data: "), "{not_base64}");
    }
}

#[cfg(test)]
mod archive_image_ocr_tests {
    use super::*;

    #[test]
    fn archive_image_ocr_rules_validate_and_round_trip() {
        let config: ImageExtractionConfig = serde_json::from_value(serde_json::json!({
            "archive_member_image_ocr": {
                "APPLICATION/DOCX": false,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document": false,
                "application/x-custom-document": true
            }
        }))
        .expect("valid rules");
        assert_eq!(config.archive_member_image_ocr.len(), 2);
        let encoded = serde_json::to_value(&config).expect("serialize");
        let decoded: ImageExtractionConfig = serde_json::from_value(encoded).expect("deserialize");
        assert_eq!(decoded.archive_member_image_ocr, config.archive_member_image_ocr);
        assert!(
            serde_json::to_value(ImageExtractionConfig::default())
                .expect("serialize default")
                .get("archive_member_image_ocr")
                .is_none()
        );

        for rules in [
            serde_json::json!({"application/docx": false, "application/vnd.openxmlformats-officedocument.wordprocessingml.document": true}),
            serde_json::json!({"application/*": true}),
            serde_json::json!({"not a mime": true}),
            serde_json::json!({"application/pdf; charset=utf-8": true}),
            serde_json::json!({"application/pdf": "false"}),
        ] {
            assert!(
                serde_json::from_value::<ImageExtractionConfig>(serde_json::json!({
                    "archive_member_image_ocr": rules
                }))
                .is_err()
            );
        }
    }

    #[test]
    fn archive_image_ocr_native_rules_are_validated() {
        let config = crate::core::config::ExtractionConfig {
            images: Some(ImageExtractionConfig {
                archive_member_image_ocr: HashMap::from([
                    ("application/docx".to_string(), false),
                    (
                        "application/vnd.openxmlformats-officedocument.wordprocessingml.document".to_string(),
                        true,
                    ),
                ]),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }
}

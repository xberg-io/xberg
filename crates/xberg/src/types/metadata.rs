//! Metadata types for extraction results.
//!
//! This module defines metadata structures for various document formats.

use std::borrow::Cow;

use ahash::AHashMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap};

pub use super::pdf_metadata::PdfMetadata;

use super::formats::ImagePreprocessingMetadata;
use super::page::PageStructure;

/// Custom serialization and deserialization for AHashMap<Cow<'static, str>, Value>.
///
/// serde doesn't natively support serializing Cow keys, so we convert to/from
/// a map for the wire format (serialized in sorted key order), while keeping the in-memory
/// representation optimized with Cow keys (avoiding allocations for static strings).
mod additional_serde {
    use super::*;

    pub(crate) fn serialize<S>(
        map: &AHashMap<Cow<'static, str>, serde_json::Value>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let sorted: BTreeMap<&str, &serde_json::Value> = map.iter().map(|(k, v)| (k.as_ref(), v)).collect();
        sorted.serialize(serializer)
    }

    pub(crate) fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<AHashMap<Cow<'static, str>, serde_json::Value>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let map = HashMap::<String, serde_json::Value>::deserialize(deserializer)?;
        let result = map.into_iter().map(|(k, v)| (Cow::Owned(k), v)).collect();
        Ok(result)
    }

    pub(crate) fn is_empty(map: &AHashMap<Cow<'static, str>, serde_json::Value>) -> bool {
        map.is_empty()
    }
}

/// Format-specific metadata (discriminated union).
///
/// Only one format type can exist per extraction result. This provides
/// type-safe, clean metadata without nested optionals.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "format_type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum FormatMetadata {
    /// Metadata extracted from a PDF document.
    Pdf(PdfMetadata),
    /// Metadata extracted from a DOCX Word document.
    Docx(Box<DocxMetadata>),
    /// Metadata extracted from an Excel spreadsheet.
    Excel(ExcelMetadata),
    /// Metadata extracted from an email message (EML/MSG).
    Email(EmailMetadata),
    /// Metadata extracted from a PowerPoint presentation.
    Pptx(PptxMetadata),
    /// Metadata extracted from an archive (ZIP, TAR, 7Z, etc.).
    Archive(ArchiveMetadata),
    /// Metadata extracted from a raster or vector image.
    Image(ImageMetadata),
    /// Metadata extracted from an XML document.
    Xml(XmlMetadata),
    /// Metadata extracted from a plain-text file.
    Text(TextMetadata),
    /// Metadata extracted from an HTML document.
    Html(Box<HtmlMetadata>),
    /// Metadata produced by an OCR pipeline.
    Ocr(OcrMetadata),
    /// Metadata extracted from a CSV or TSV file.
    Csv(CsvMetadata),
    /// Metadata extracted from a BibTeX bibliography file.
    Bibtex(BibtexMetadata),
    /// Metadata extracted from a citation file (RIS, PubMed, EndNote).
    Citation(CitationMetadata),
    /// Metadata extracted from a FictionBook (FB2) e-book.
    FictionBook(FictionBookMetadata),
    /// Metadata extracted from a dBASE (DBF) database file.
    Dbf(DbfMetadata),
    /// Metadata extracted from a JATS (Journal Article Tag Suite) XML file.
    Jats(JatsMetadata),
    /// Metadata extracted from an EPUB e-book.
    Epub(EpubMetadata),
    /// Metadata extracted from an Outlook PST archive.
    Pst(PstMetadata),
    /// Metadata extracted from an audio or video file.
    Audio(AudioMetadata),
    /// Code (tree-sitter analyzable source). Carries the structural chunks (function,
    /// class, and module boundaries) produced by the tree-sitter extractor, consumed by
    /// the chunking pipeline to emit structure-aware `Chunk`s instead of falling back to
    /// text-based splitting.
    ///
    /// Wraps [`CodeMetadata`] (a named struct) rather than `Vec<CodeChunkInfo>` directly:
    /// `FormatMetadata` is internally tagged (`#[serde(tag = "format_type")]`), and serde
    /// cannot serialize a tagged newtype variant that wraps a sequence — the tag has no
    /// map to live in. Wrapping a struct gives serde a map to hold the tag, and keeps this
    /// variant shape consistent with every sibling (`Variant(XMetadata)`) so the derived
    /// OpenAPI discriminator can reference a named component schema.
    Code(CodeMetadata),
    /// Summary of a GeoJSON document replaced by aggregates.
    #[serde(rename = "geojson")]
    GeoJson(GeoJsonMetadata),
    /// Summary of a DXF drawing.
    Dxf(DxfMetadata),
    /// Summary of a GPX file.
    Gpx(GpxMetadata),
    /// Summary of a GML file.
    Gml(GmlMetadata),
    /// Summary of an IFC building model.
    Ifc(IfcMetadata),
    /// Summary of a STEP model that is not IFC.
    Step(IfcMetadata),
    /// Summary of an IGES model.
    Iges(IgesMetadata),
    /// Summary of a shapefile or a zipped shapefile bundle.
    Shapefile(ShapefileMetadata),
}

/// Code-format metadata: the structural chunks produced by tree-sitter parsing.
///
/// Wrapped by [`FormatMetadata::Code`]. Kept as a named struct (rather than an inline
/// enum-variant body) so serde can tag it under internal tagging and utoipa can emit a
/// referenceable `CodeMetadata` component in the OpenAPI schema.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CodeMetadata {
    /// Structural code chunks (function/class/module boundaries).
    pub chunks: Vec<CodeChunkInfo>,
    /// Hierarchical key/value data tree extracted from data-format source
    /// (JSON, YAML, TOML, XML, CSV, etc.), when data extraction was enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub data: Option<CodeDataNode>,
}

/// A single structurally-meaningful code chunk produced by tree-sitter parsing.
///
/// Purpose-built payload owned by xberg — deliberately does not expose the upstream
/// `tree_sitter_language_pack` types, so binding generators never need to resolve an
/// external crate's types across FFI/language boundaries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CodeChunkInfo {
    /// The raw source text of this chunk.
    pub text: String,
    /// Hierarchical path of enclosing structural items (e.g. `["MyClass", "my_method"]`).
    pub context_path: Vec<String>,
    /// Tree-sitter node kinds that appear at the top level of this chunk (e.g.
    /// `"function_definition"`, `"class_definition"`).
    pub node_types: Vec<String>,
    /// Inclusive start byte offset of this chunk in the original source.
    pub byte_start: usize,
    /// Exclusive end byte offset of this chunk in the original source.
    pub byte_end: usize,
}

/// Discriminates the shape of a [`CodeDataNode`].
///
/// Purpose-built mirror of `tree_sitter_language_pack::DataNodeKind` — kept as an
/// xberg-owned type so binding generators never need to resolve the upstream crate's
/// types across FFI/language boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub enum CodeDataNodeKind {
    /// A key/value pair or mapping (JSON/TOML/properties/YAML/HCL/CUE/KDL pair, or a
    /// wrapper "object"/"mapping" container).
    #[default]
    KeyValue,
    /// An XML element with a tag name in `key` and attributes in `attributes`.
    Element,
    /// A positional sequence item (JSON array element, YAML block sequence item,
    /// CSV/PSV row or cell).
    Sequence,
}

/// An XML-style attribute attached to an [`Element`](CodeDataNodeKind::Element) node.
///
/// Populated only for `CodeDataNodeKind::Element`; always empty for `KeyValue` and
/// `Sequence` nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CodeDataAttribute {
    /// Attribute name (e.g. `"class"`, `"href"`).
    pub name: String,
    /// Attribute value as a raw string (quotes stripped).
    pub value: String,
    /// Inclusive start byte offset of the `name="value"` attribute token.
    pub byte_start: usize,
    /// Exclusive end byte offset of the `name="value"` attribute token.
    pub byte_end: usize,
}

/// A node in the hierarchical data tree produced by data-format extraction.
///
/// Purpose-built payload owned by xberg — mirrors
/// `tree_sitter_language_pack::DataNode` but flattens its `Span` down to plain byte
/// offsets, so binding generators never need to resolve an external crate's types
/// across FFI/language boundaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "api", schema(no_recursion))]
pub struct CodeDataNode {
    /// Whether this node is a key/value pair, XML element, or sequence item.
    pub kind: CodeDataNodeKind,
    /// Key, attribute name, tag name, or positional index (`"0"`, `"1"`, …).
    /// `None` at the document root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Leaf scalar value, if any. `None` for containers (objects, arrays, XML
    /// elements with child elements).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// Attributes on element-shape nodes (XML `STag` attributes). Empty for all
    /// other kinds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<CodeDataAttribute>,
    /// Children for nested containers and XML element bodies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<CodeDataNode>,
    /// Inclusive start byte offset of this node in the original source.
    pub byte_start: usize,
    /// Exclusive end byte offset of this node in the original source.
    pub byte_end: usize,
}

impl Default for FormatMetadata {
    fn default() -> Self {
        Self::Text(TextMetadata {
            line_count: 0,
            word_count: 0,
            character_count: 0,
            headers: None,
            links: None,
            code_blocks: None,
        })
    }
}

impl FormatMetadata {
    /// Returns the Excel metadata if this is an Excel format, or `None` otherwise.
    pub fn excel(&self) -> Option<&ExcelMetadata> {
        if let Self::Excel(e) = self { Some(e) } else { None }
    }

    /// Returns the HTML metadata if this is an HTML format, or `None` otherwise.
    pub fn html(&self) -> Option<&HtmlMetadata> {
        if let Self::Html(h) = self { Some(h) } else { None }
    }
}

impl std::fmt::Display for FormatMetadata {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pdf(_) => f.write_str("pdf"),
            Self::Docx(_) => f.write_str("docx"),
            Self::Excel(_) => f.write_str("excel"),
            Self::Email(_) => f.write_str("email"),
            Self::Pptx(_) => f.write_str("pptx"),
            Self::Archive(_) => f.write_str("archive"),
            Self::Image(image) => f.write_str(&image.format.to_uppercase()),
            Self::Xml(_) => f.write_str("xml"),
            Self::Text(_) => f.write_str("text"),
            Self::Html(_) => f.write_str("html"),
            Self::Ocr(_) => f.write_str("ocr"),
            Self::Csv(_) => f.write_str("csv"),
            Self::Bibtex(_) => f.write_str("bibtex"),
            Self::Citation(_) => f.write_str("citation"),
            Self::FictionBook(_) => f.write_str("fictionbook"),
            Self::Dbf(_) => f.write_str("dbf"),
            Self::Jats(_) => f.write_str("jats"),
            Self::Epub(_) => f.write_str("epub"),
            Self::Pst(_) => f.write_str("pst"),
            Self::Audio(_) => f.write_str("audio"),
            Self::Code(_) => f.write_str("code"),
            Self::GeoJson(_) => f.write_str("geojson"),
            Self::Dxf(_) => f.write_str("dxf"),
            Self::Gpx(_) => f.write_str("gpx"),
            Self::Gml(_) => f.write_str("gml"),
            Self::Ifc(_) => f.write_str("ifc"),
            Self::Step(_) => f.write_str("step"),
            Self::Iges(_) => f.write_str("iges"),
            Self::Shapefile(_) => f.write_str("shapefile"),
        }
    }
}

#[cfg(feature = "api")]
const FORMAT_METADATA_BRANCHES: &[(&str, &[&str])] = &[
    ("PdfMetadata", &["pdf"]),
    ("DocxMetadata", &["docx"]),
    ("ExcelMetadata", &["excel"]),
    ("EmailMetadata", &["email"]),
    ("PptxMetadata", &["pptx"]),
    ("ArchiveMetadata", &["archive"]),
    ("ImageMetadata", &["image"]),
    ("XmlMetadata", &["xml"]),
    ("TextMetadata", &["text"]),
    ("HtmlMetadata", &["html"]),
    ("OcrMetadata", &["ocr"]),
    ("CsvMetadata", &["csv"]),
    ("BibtexMetadata", &["bibtex"]),
    ("CitationMetadata", &["citation"]),
    ("FictionBookMetadata", &["fiction_book"]),
    ("DbfMetadata", &["dbf"]),
    ("JatsMetadata", &["jats"]),
    ("EpubMetadata", &["epub"]),
    ("PstMetadata", &["pst"]),
    ("AudioMetadata", &["audio"]),
    ("CodeMetadata", &["code"]),
    ("GeoJsonMetadata", &["geojson"]),
    ("DxfMetadata", &["dxf"]),
    ("IfcMetadata", &["ifc", "step"]),
    ("IgesMetadata", &["iges"]),
    ("ShapefileMetadata", &["shapefile"]),
    ("GpxMetadata", &["gpx"]),
    ("GmlMetadata", &["gml"]),
];

#[cfg(feature = "api")]
fn tagged_metadata_name(schema: &str) -> String {
    format!("Tagged{schema}")
}

#[cfg(feature = "api")]
fn tagged_metadata_schema(schema: &str, tags: &[&str]) -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    use utoipa::openapi::Ref;
    use utoipa::openapi::schema::{AllOfBuilder, ObjectBuilder, Type};

    let tag = ObjectBuilder::new()
        .schema_type(Type::String)
        .enum_values(Some(tags.iter().copied()));
    let tagged = ObjectBuilder::new()
        .property("format_type", tag)
        .required("format_type");
    AllOfBuilder::new()
        .item(Ref::from_schema_name(schema))
        .item(tagged)
        .into()
}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for FormatMetadata {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::Ref;
        use utoipa::openapi::schema::{Discriminator, OneOfBuilder};

        let mapping = FORMAT_METADATA_BRANCHES.iter().flat_map(|(schema, tags)| {
            tags.iter()
                .map(move |&tag| (tag, format!("#/components/schemas/{}", tagged_metadata_name(schema))))
        });
        let mut builder = OneOfBuilder::new()
            .description(Some(
                "Format-specific metadata (discriminated union). \
                 Only one format type can exist per extraction result.",
            ))
            .discriminator(Some(Discriminator::with_mapping("format_type", mapping)));

        // Named wrappers make the discriminator targets direct oneOf members.
        for &(schema, _) in FORMAT_METADATA_BRANCHES {
            builder = builder.item(Ref::from_schema_name(tagged_metadata_name(schema)));
        }
        builder.into()
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for FormatMetadata {
    fn schemas(schemas: &mut Vec<(String, utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>)>) {
        use utoipa::{PartialSchema, ToSchema};

        macro_rules! push_schema {
            ($t:ty) => {
                schemas.push((<$t as ToSchema>::name().into(), <$t as PartialSchema>::schema()));
                <$t as ToSchema>::schemas(schemas);
            };
        }

        push_schema!(PdfMetadata);
        push_schema!(DocxMetadata);
        push_schema!(BibtexMetadata);
        push_schema!(CitationMetadata);
        push_schema!(FictionBookMetadata);
        push_schema!(DbfMetadata);
        push_schema!(EpubMetadata);
        push_schema!(JatsMetadata);
        push_schema!(ExcelMetadata);
        push_schema!(EmailMetadata);
        push_schema!(PptxMetadata);
        push_schema!(ArchiveMetadata);
        push_schema!(ImageMetadata);
        push_schema!(XmlMetadata);
        push_schema!(TextMetadata);
        push_schema!(HtmlMetadata);
        push_schema!(OcrMetadata);
        push_schema!(CsvMetadata);
        push_schema!(PstMetadata);
        push_schema!(AudioMetadata);
        push_schema!(CodeMetadata);
        push_schema!(GeoJsonMetadata);
        push_schema!(DxfMetadata);
        push_schema!(IfcMetadata);
        push_schema!(IgesMetadata);
        push_schema!(ShapefileMetadata);
        push_schema!(GpxMetadata);
        push_schema!(GmlMetadata);

        for &(schema, tags) in FORMAT_METADATA_BRANCHES {
            schemas.push((tagged_metadata_name(schema), tagged_metadata_schema(schema, tags)));
        }
    }
}

/// Extraction result metadata.
///
/// Contains common fields applicable to all formats, format-specific metadata
/// via a discriminated union, and additional custom fields from postprocessors.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct Metadata {
    /// Document title
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// Document subject or description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,

    /// Primary author(s) - always Vec for consistency
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authors: Option<Vec<String>>,

    /// Keywords/tags - always Vec for consistency
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,

    /// Primary language (ISO 639 code)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,

    /// Creation timestamp (ISO 8601 format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,

    /// Last modification timestamp (ISO 8601 format)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,

    /// User who created the document
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,

    /// User who last modified the document
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_by: Option<String>,

    /// Page/slide/sheet structure with boundaries
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub pages: Option<PageStructure>,

    /// Format-specific metadata (discriminated union)
    ///
    /// Contains detailed metadata specific to the document format.
    /// Serialized as a nested `"format"` object with a `format_type` discriminator field.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub format: Option<FormatMetadata>,

    /// Image preprocessing metadata (when OCR preprocessing was applied)
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub image_preprocessing: Option<ImagePreprocessingMetadata>,

    /// Extraction duration in milliseconds (for benchmarking).
    ///
    /// This field is populated by batch extraction to provide per-file timing
    /// information. It's `None` for single-file extraction (which uses external timing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extraction_duration_ms: Option<u64>,

    /// Document category (from frontmatter or classification).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,

    /// Document tags (from frontmatter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,

    /// Document version string (from frontmatter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_version: Option<String>,

    /// Abstract or summary text (from frontmatter).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abstract_text: Option<String>,

    /// Output format identifier (e.g., "markdown", "html", "text").
    ///
    /// Set by the output format pipeline stage when format conversion is applied.
    /// Previously stored in `metadata.additional["output_format"]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,

    /// Whether OCR was used during extraction.
    ///
    /// Set to `true` whenever the extraction pipeline ran an OCR backend
    /// (Tesseract, PaddleOCR, VLM, etc.) and used that output as the primary
    /// or fallback text. `false` means native text extraction was used exclusively.
    #[serde(default)]
    pub ocr_used: bool,

    /// Which input of an extraction call produced this document.
    ///
    /// `None` for a document that did not come through `extract` or a batch call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    #[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
    pub source: Option<SourceInfo>,

    /// Additional custom fields from postprocessors.
    ///
    /// Serialized as a nested `"additional"` object (not flattened at root level).
    /// Uses `Cow<'static, str>` keys so static string keys avoid allocation.
    #[serde(
        skip_serializing_if = "additional_serde::is_empty",
        serialize_with = "additional_serde::serialize",
        deserialize_with = "additional_serde::deserialize",
        default
    )]
    #[cfg_attr(feature = "api", schema(value_type = HashMap<String, serde_json::Value>))]
    pub additional: AHashMap<Cow<'static, str>, serde_json::Value>,
}

impl Metadata {
    /// Set `created_at` from the date a document states. Text that is not a date is kept under
    /// `additional["source_date"]`.
    // Callers are feature-gated, so a narrow build compiles this with no users. ~keep
    #[allow(dead_code)]
    pub(crate) fn record_created_at(&mut self, raw: Option<&str>) {
        let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
            return;
        };
        match crate::utils::datetime::normalize_document_date(raw) {
            Some(date) => self.created_at = Some(date),
            None => {
                self.additional
                    .insert(Cow::Borrowed(crate::types::metadata_keys::SOURCE_DATE), raw.into());
            }
        }
    }

    /// Returns `true` when no metadata fields, format-specific metadata, or
    /// additional postprocessor fields are populated.
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.subject.is_none()
            && self.authors.is_none()
            && self.keywords.is_none()
            && self.language.is_none()
            && self.created_at.is_none()
            && self.modified_at.is_none()
            && self.created_by.is_none()
            && self.modified_by.is_none()
            && self.pages.is_none()
            && self.format.is_none()
            && self.image_preprocessing.is_none()
            && self.extraction_duration_ms.is_none()
            && self.category.is_none()
            && self.tags.is_none()
            && self.document_version.is_none()
            && self.abstract_text.is_none()
            && self.output_format.is_none()
            && !self.ocr_used
            && self.source.is_none()
            && self.additional.is_empty()
    }
}

/// The input a document was extracted from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "alef-meta", alef(since = "2.0.0"))]
pub struct SourceInfo {
    /// Position of the input in the call, starting at 0. Documents found by following links are
    /// numbered after the original inputs.
    pub index: u64,
    /// The URI or file name of the input, or `<bytes>` for unnamed bytes.
    pub uri: String,
    /// How the input was read: `bytes`, `uri`, `url_document` or `url_page`.
    pub kind: String,
    /// The path or URL that was read after resolving the URI and following redirects.
    pub final_uri: String,
}

/// Excel/spreadsheet format metadata.
///
/// Identifies the document as a spreadsheet source via the `FormatMetadata::Excel`
/// discriminant. Sheet count and sheet names are stored inside this struct.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ExcelMetadata {
    /// Number of sheets in the workbook.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_count: Option<u32>,

    /// Names of all sheets in the workbook.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_names: Option<Vec<String>>,
}

/// Email metadata extracted from .eml and .msg files.
///
/// Includes sender/recipient information, message ID, and attachment list.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct EmailMetadata {
    /// Sender's email address
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_email: Option<String>,

    /// Sender's display name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,

    /// Primary recipients
    pub to_emails: Vec<String>,
    /// CC recipients
    pub cc_emails: Vec<String>,
    /// BCC recipients
    pub bcc_emails: Vec<String>,

    /// Message-ID header value
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,

    /// List of attachment filenames
    pub attachments: Vec<String>,
}

/// Archive (ZIP/TAR/7Z) metadata.
///
/// Extracted from compressed archive files containing file lists and size information.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ArchiveMetadata {
    /// Archive format ("ZIP", "TAR", "7Z", etc.)
    #[cfg_attr(feature = "api", schema(value_type = String))]
    pub format: Cow<'static, str>,
    /// Total number of files in the archive
    pub file_count: u32,
    /// List of file paths within the archive
    pub file_list: Vec<String>,
    /// Total uncompressed size in bytes
    pub total_size: u64,

    /// Compressed size in bytes (if available)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compressed_size: Option<u64>,
}

/// Image metadata extracted from image files.
///
/// Includes dimensions, format, and EXIF data.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ImageMetadata {
    /// Image width in pixels
    pub width: u32,
    /// Image height in pixels
    pub height: u32,
    /// Image format (e.g., "PNG", "JPEG", "TIFF")
    pub format: String,
    /// EXIF metadata tags
    pub exif: HashMap<String, String>,
    /// GeoTIFF georeferencing of a TIFF image
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub georeferencing: Option<GeoTiffMetadata>,
}

/// XML metadata extracted during XML parsing.
///
/// Provides statistics about XML document structure.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct XmlMetadata {
    /// Total number of XML elements processed
    pub element_count: u32,
    /// List of unique element tag names (sorted)
    pub unique_elements: Vec<String>,
}

/// A link extracted from Markdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MarkdownLink {
    /// Visible link text.
    pub text: String,
    /// Link destination.
    pub url: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MarkdownLinkWire {
    Positional((String, String)),
    Named { text: String, url: String },
}

// ~keep Positional-array JSON is still accepted here (and on the sibling
// MarkdownCodeBlock/KeyValueAttribute/ImageDimensions types below) for 1.0.x wire
// compatibility; only the named-object form is emitted now.
impl<'de> Deserialize<'de> for MarkdownLink {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match MarkdownLinkWire::deserialize(deserializer)? {
            MarkdownLinkWire::Positional(link) => link.into(),
            MarkdownLinkWire::Named { text, url } => Self { text, url },
        })
    }
}

impl From<(String, String)> for MarkdownLink {
    fn from((text, url): (String, String)) -> Self {
        Self { text, url }
    }
}

impl From<MarkdownLink> for (String, String) {
    fn from(link: MarkdownLink) -> Self {
        (link.text, link.url)
    }
}

/// A fenced code block extracted from Markdown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MarkdownCodeBlock {
    /// Declared language identifier, or an empty string when absent.
    pub language: String,
    /// Code block content.
    pub code: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MarkdownCodeBlockWire {
    Positional((String, String)),
    Named { language: String, code: String },
}

impl<'de> Deserialize<'de> for MarkdownCodeBlock {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match MarkdownCodeBlockWire::deserialize(deserializer)? {
            MarkdownCodeBlockWire::Positional(block) => block.into(),
            MarkdownCodeBlockWire::Named { language, code } => Self { language, code },
        })
    }
}

impl From<(String, String)> for MarkdownCodeBlock {
    fn from((language, code): (String, String)) -> Self {
        Self { language, code }
    }
}

impl From<MarkdownCodeBlock> for (String, String) {
    fn from(block: MarkdownCodeBlock) -> Self {
        (block.language, block.code)
    }
}

/// A string key-value attribute.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct KeyValueAttribute {
    /// Attribute name.
    pub key: String,
    /// Attribute value.
    pub value: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum KeyValueAttributeWire {
    Positional((String, String)),
    Named { key: String, value: String },
}

impl<'de> Deserialize<'de> for KeyValueAttribute {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match KeyValueAttributeWire::deserialize(deserializer)? {
            KeyValueAttributeWire::Positional(attribute) => attribute.into(),
            KeyValueAttributeWire::Named { key, value } => Self { key, value },
        })
    }
}

impl From<(String, String)> for KeyValueAttribute {
    fn from((key, value): (String, String)) -> Self {
        Self { key, value }
    }
}

impl From<KeyValueAttribute> for (String, String) {
    fn from(attribute: KeyValueAttribute) -> Self {
        (attribute.key, attribute.value)
    }
}

/// Image dimensions in pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ImageDimensions {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ImageDimensionsWire {
    Positional((u32, u32)),
    Named { width: u32, height: u32 },
}

impl<'de> Deserialize<'de> for ImageDimensions {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(match ImageDimensionsWire::deserialize(deserializer)? {
            ImageDimensionsWire::Positional(dimensions) => dimensions.into(),
            ImageDimensionsWire::Named { width, height } => Self { width, height },
        })
    }
}

#[cfg(feature = "api")]
fn named_pair_schema(
    first_field: &str,
    second_field: &str,
    item_type: utoipa::openapi::schema::Type,
) -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
    use utoipa::openapi::schema::{Object, ObjectBuilder, Type};

    ObjectBuilder::new()
        .schema_type(Type::Object)
        .property(first_field, Object::with_type(item_type.clone()))
        .required(first_field)
        .property(second_field, Object::with_type(item_type))
        .required(second_field)
        .into()
}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for MarkdownLink {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        named_pair_schema("text", "url", utoipa::openapi::schema::Type::String)
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for MarkdownLink {}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for MarkdownCodeBlock {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        named_pair_schema("language", "code", utoipa::openapi::schema::Type::String)
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for MarkdownCodeBlock {}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for KeyValueAttribute {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        named_pair_schema("key", "value", utoipa::openapi::schema::Type::String)
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for KeyValueAttribute {}

#[cfg(feature = "api")]
impl utoipa::PartialSchema for ImageDimensions {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        named_pair_schema("width", "height", utoipa::openapi::schema::Type::Integer)
    }
}

#[cfg(feature = "api")]
impl utoipa::ToSchema for ImageDimensions {}

impl From<(u32, u32)> for ImageDimensions {
    fn from((width, height): (u32, u32)) -> Self {
        Self { width, height }
    }
}

impl From<ImageDimensions> for (u32, u32) {
    fn from(dimensions: ImageDimensions) -> Self {
        (dimensions.width, dimensions.height)
    }
}

/// Text/Markdown metadata.
///
/// Extracted from plain text and Markdown files. Includes word counts and,
/// for Markdown, structural elements like headers and links.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct TextMetadata {
    /// Number of lines in the document
    pub line_count: u32,
    /// Number of words
    pub word_count: u32,
    /// Number of characters
    pub character_count: u32,

    /// Markdown headers (headings text only, for Markdown files)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Vec<String>>,

    /// Markdown links (for Markdown files).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<MarkdownLink>>,

    /// Code blocks (for Markdown files).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_blocks: Option<Vec<MarkdownCodeBlock>>,
}

/// Text direction enumeration for HTML documents.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum TextDirection {
    /// Left-to-right text direction
    #[serde(rename = "ltr")]
    LeftToRight,
    /// Right-to-left text direction
    #[serde(rename = "rtl")]
    RightToLeft,
    /// Automatic text direction detection
    #[serde(rename = "auto")]
    Auto,
}

/// Header/heading element metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct HeaderMetadata {
    /// Header level: 1 (h1) through 6 (h6)
    pub level: u8,
    /// Normalized text content of the header
    pub text: String,
    /// HTML id attribute if present
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Document tree depth at the header element
    pub depth: u32,
    /// Byte offset in original HTML document
    pub html_offset: u32,
}

/// Link element metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct LinkMetadata {
    /// The href URL value
    pub href: String,
    /// Link text content (normalized)
    pub text: String,
    /// Optional title attribute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Link type classification
    pub link_type: LinkType,
    /// Rel attribute values
    pub rel: Vec<String>,
    /// Additional attributes as key-value pairs.
    pub attributes: Vec<KeyValueAttribute>,
}

/// Link type classification.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum LinkType {
    /// Anchor link (#section)
    Anchor,
    /// Internal link (same domain)
    Internal,
    /// External link (different domain)
    External,
    /// Email link (mailto:)
    Email,
    /// Phone link (tel:)
    Phone,
    /// Other link type
    Other,
}

/// Image element metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ImageMetadataType {
    /// Image source (URL, data URI, or SVG content)
    pub src: String,
    /// Alternative text from alt attribute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Title attribute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Image dimensions if available.
    pub dimensions: Option<ImageDimensions>,
    /// Image type classification
    pub image_type: ImageType,
    /// Additional attributes as key-value pairs.
    pub attributes: Vec<KeyValueAttribute>,
}

/// Image type classification.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum ImageType {
    /// Data URI image
    #[serde(rename = "data-uri")]
    DataUri,
    /// Inline SVG
    #[serde(rename = "inline-svg")]
    InlineSvg,
    /// External image URL
    External,
    /// Relative path image
    Relative,
}

/// Structured data (Schema.org, microdata, RDFa) block.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct StructuredData {
    /// Type of structured data
    pub data_type: StructuredDataType,
    /// Raw JSON string representation
    pub raw_json: String,
    /// Schema type if detectable (e.g., "Article", "Event", "Product")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_type: Option<String>,
}

/// Structured data type classification.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum StructuredDataType {
    /// JSON-LD structured data
    #[serde(rename = "json-ld")]
    JsonLd,
    /// Microdata
    Microdata,
    /// RDFa
    #[serde(rename = "rdfa")]
    RDFa,
}

/// HTML metadata extracted from HTML documents.
///
/// Includes document-level metadata, Open Graph data, Twitter Card metadata,
/// and extracted structural elements (headers, links, images, structured data).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct HtmlMetadata {
    /// Document title from `<title>` tag
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,

    /// Document description from `<meta name="description">` tag
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Document keywords from `<meta name="keywords">` tag, split on commas
    #[serde(default)]
    pub keywords: Vec<String>,

    /// Document author from `<meta name="author">` tag
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,

    /// Canonical URL from `<link rel="canonical">` tag
    #[serde(skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,

    /// Base URL from `<base href="">` tag for resolving relative URLs
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_href: Option<String>,

    /// Document language from `lang` attribute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,

    /// Document text direction from `dir` attribute
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub text_direction: Option<TextDirection>,

    /// Open Graph metadata (og:* properties) for social media
    /// Keys like "title", "description", "image", "url", etc.
    #[serde(default)]
    pub open_graph: BTreeMap<String, String>,

    /// Twitter Card metadata (twitter:* properties)
    /// Keys like "card", "site", "creator", "title", "description", "image", etc.
    #[serde(default)]
    pub twitter_card: BTreeMap<String, String>,

    /// Additional meta tags not covered by specific fields
    /// Keys are meta name/property attributes, values are content
    #[serde(default)]
    pub meta_tags: BTreeMap<String, String>,

    /// Extracted header elements with hierarchy
    #[serde(default)]
    pub headers: Vec<HeaderMetadata>,

    /// Extracted hyperlinks with type classification
    #[serde(default)]
    pub links: Vec<LinkMetadata>,

    /// Extracted images with source and dimensions
    #[serde(default)]
    pub images: Vec<ImageMetadataType>,

    /// Extracted structured data blocks
    #[serde(default)]
    pub structured_data: Vec<StructuredData>,
}

impl HtmlMetadata {
    /// Check if metadata is empty (no meaningful content extracted).
    #[cfg(feature = "html")]
    pub(crate) fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.description.is_none()
            && self.keywords.is_empty()
            && self.author.is_none()
            && self.canonical_url.is_none()
            && self.base_href.is_none()
            && self.language.is_none()
            && self.text_direction.is_none()
            && self.open_graph.is_empty()
            && self.twitter_card.is_empty()
            && self.meta_tags.is_empty()
            && self.headers.is_empty()
            && self.links.is_empty()
            && self.images.is_empty()
            && self.structured_data.is_empty()
    }
}

#[cfg(feature = "html")]
impl From<html_to_markdown_rs::HtmlMetadata> for HtmlMetadata {
    fn from(metadata: html_to_markdown_rs::HtmlMetadata) -> Self {
        // A direction added upstream later must not stop the build; it degrades to Auto.
        let text_dir = metadata.document.text_direction.map(|td| {
            #[allow(unreachable_patterns)]
            match td {
                html_to_markdown_rs::TextDirection::LeftToRight => TextDirection::LeftToRight,
                html_to_markdown_rs::TextDirection::RightToLeft => TextDirection::RightToLeft,
                html_to_markdown_rs::TextDirection::Auto => TextDirection::Auto,
                _ => TextDirection::Auto,
            }
        });

        HtmlMetadata {
            title: metadata.document.title,
            description: metadata.document.description,
            keywords: metadata.document.keywords,
            author: metadata.document.author,
            canonical_url: metadata.document.canonical_url,
            base_href: metadata.document.base_href,
            language: metadata.document.language,
            text_direction: text_dir,
            open_graph: metadata.document.open_graph,
            twitter_card: metadata.document.twitter_card,
            meta_tags: metadata.document.meta_tags,
            headers: metadata
                .headers
                .into_iter()
                .map(|h| HeaderMetadata {
                    level: h.level,
                    text: h.text,
                    id: h.id,
                    depth: h.depth as u32,
                    html_offset: h.html_offset as u32,
                })
                .collect(),
            links: metadata
                .links
                .into_iter()
                .map(|l| LinkMetadata {
                    href: l.href,
                    text: l.text,
                    title: l.title,
                    // A link kind added upstream later must not stop the build; it is Other.
                    link_type: {
                        #[allow(unreachable_patterns)]
                        match l.link_type {
                            html_to_markdown_rs::LinkType::Anchor => LinkType::Anchor,
                            html_to_markdown_rs::LinkType::Internal => LinkType::Internal,
                            html_to_markdown_rs::LinkType::External => LinkType::External,
                            html_to_markdown_rs::LinkType::Email => LinkType::Email,
                            html_to_markdown_rs::LinkType::Phone => LinkType::Phone,
                            html_to_markdown_rs::LinkType::Other => LinkType::Other,
                            _ => LinkType::Other,
                        }
                    },
                    rel: l.rel,
                    attributes: l.attributes.into_iter().map(Into::into).collect(),
                })
                .collect(),
            images: metadata
                .images
                .into_iter()
                .map(|img| ImageMetadataType {
                    src: img.src,
                    alt: img.alt,
                    title: img.title,
                    dimensions: img.dimensions.map(|d| ImageDimensions {
                        width: d.width,
                        height: d.height,
                    }),
                    image_type: match img.image_type {
                        html_to_markdown_rs::ImageType::DataUri => ImageType::DataUri,
                        html_to_markdown_rs::ImageType::InlineSvg => ImageType::InlineSvg,
                        html_to_markdown_rs::ImageType::External => ImageType::External,
                        html_to_markdown_rs::ImageType::Relative => ImageType::Relative,
                    },
                    attributes: img.attributes.into_iter().map(Into::into).collect(),
                })
                .collect(),
            structured_data: metadata
                .structured_data
                .into_iter()
                .map(|sd| StructuredData {
                    data_type: match sd.data_type {
                        html_to_markdown_rs::StructuredDataType::JsonLd => StructuredDataType::JsonLd,
                        html_to_markdown_rs::StructuredDataType::Microdata => StructuredDataType::Microdata,
                        html_to_markdown_rs::StructuredDataType::RDFa => StructuredDataType::RDFa,
                    },
                    raw_json: sd.raw_json,
                    schema_type: sd.schema_type,
                })
                .collect(),
        }
    }
}

/// OCR processing metadata.
///
/// Captures information about OCR processing configuration and results.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct OcrMetadata {
    /// OCR language code(s) used
    pub language: String,
    /// Tesseract Page Segmentation Mode (PSM)
    pub psm: i32,
    /// Output format (e.g., "text", "hocr")
    pub output_format: String,
    /// Number of tables detected
    pub table_count: u32,

    /// Number of rows in the detected table (if a single table was found).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_rows: Option<u32>,

    /// Number of columns in the detected table (if a single table was found).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_cols: Option<u32>,
}

/// PowerPoint presentation metadata.
///
/// Extracted from PPTX files containing slide counts and presentation details.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct PptxMetadata {
    /// Total number of slides in the presentation
    pub slide_count: u32,
    /// Names of slides (if available)
    pub slide_names: Vec<String>,
    /// Number of embedded images
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_count: Option<u32>,
    /// Number of tables
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_count: Option<u32>,
}

/// Word document metadata.
///
/// Extracted from DOCX files using shared Office Open XML metadata extraction.
/// Integrates with `office_metadata` module for core/app/custom properties.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DocxMetadata {
    /// Core properties from docProps/core.xml (Dublin Core metadata)
    ///
    /// Contains title, creator, subject, keywords, dates, etc.
    /// Shared format across DOCX/PPTX/XLSX documents.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<Object>))]
    pub core_properties: Option<super::office_properties::CoreProperties>,

    /// Application properties from docProps/app.xml (Word-specific statistics)
    ///
    /// Contains word count, page count, paragraph count, editing time, etc.
    /// DOCX-specific variant of Office application properties.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(value_type = Option<Object>))]
    pub app_properties: Option<super::office_properties::DocxAppProperties>,

    /// Custom properties from docProps/custom.xml (user-defined properties)
    ///
    /// Contains key-value pairs defined by users or applications.
    /// Values can be strings, numbers, booleans, or dates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_properties: Option<HashMap<String, serde_json::Value>>,
}

/// CSV/TSV file metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CsvMetadata {
    /// Total number of data rows (excluding the header row if present).
    pub row_count: u32,
    /// Number of columns detected.
    pub column_count: u32,
    /// Field delimiter character (e.g. `","` or `"\t"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delimiter: Option<String>,
    /// Whether the first row was treated as a header.
    pub has_header: bool,
    /// Inferred data type for each column (e.g. `"string"`, `"integer"`, `"float"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column_types: Option<Vec<String>>,
}

/// BibTeX bibliography metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct BibtexMetadata {
    /// Number of entries in the bibliography.
    pub entry_count: usize,
    /// BibTeX citation keys (e.g. `"knuth1984"`) for all entries.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub citation_keys: Vec<String>,
    /// Author names collected across all bibliography entries.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub authors: Vec<String>,
    /// Earliest and latest publication years found in the bibliography.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub year_range: Option<YearRange>,
    /// Count of entries grouped by BibTeX entry type (e.g. `"article"` → 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_types: Option<BTreeMap<String, usize>>,
}

/// Citation file metadata (RIS, PubMed, EndNote).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CitationMetadata {
    /// Total number of citation records in the file.
    pub citation_count: usize,
    /// Detected citation file format (e.g. `"ris"`, `"pubmed"`, `"endnote"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Author names collected across all citation records.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub authors: Vec<String>,
    /// Earliest and latest publication years found in the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub year_range: Option<YearRange>,
    /// DOI identifiers found in the citation records.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub dois: Vec<String>,
    /// Keywords collected from all citation records.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub keywords: Vec<String>,
}

/// Year range for bibliographic metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct YearRange {
    /// Earliest (minimum) year in the range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<u32>,
    /// Latest (maximum) year in the range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    /// All individual years present in the collection.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub years: Vec<u32>,
}

/// FictionBook (FB2) metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct FictionBookMetadata {
    /// Genre tags as declared in the FB2 `<genre>` elements.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub genres: Vec<String>,
    /// Book series (sequence) names, if any.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub sequences: Vec<String>,
    /// Short annotation / summary from the FB2 `<annotation>` element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation: Option<String>,
}

/// dBASE (DBF) file metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DbfMetadata {
    /// Total number of data records in the DBF file.
    pub record_count: usize,
    /// Number of field (column) definitions.
    pub field_count: usize,
    /// Descriptor for each field in the table schema.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<DbfFieldInfo>,
}

/// dBASE field information.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DbfFieldInfo {
    /// Field (column) name.
    pub name: String,
    /// dBASE field type character (e.g. `"C"` for character, `"N"` for numeric).
    pub field_type: String,
}

/// JATS (Journal Article Tag Suite) metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct JatsMetadata {
    /// Copyright statement from the article's `<permissions>` element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    /// Open-access license URI from the article's `<license>` element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// Publication history dates keyed by event type (e.g. `"received"`, `"accepted"`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub history_dates: BTreeMap<String, String>,
    /// Authors and contributors with their stated roles.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub contributor_roles: Vec<ContributorRole>,
}

/// JATS contributor with role.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ContributorRole {
    /// Contributor display name.
    pub name: String,
    /// Contributor role (e.g. `"author"`, `"editor"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// EPUB metadata (Dublin Core extensions).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct EpubMetadata {
    /// Dublin Core `coverage` field (geographic or temporal scope).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<String>,
    /// Dublin Core `format` field (media type of the resource).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dc_format: Option<String>,
    /// Dublin Core `relation` field (related resource identifier).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    /// Dublin Core `source` field (origin resource identifier).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Dublin Core `type` field (nature or genre of the resource).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dc_type: Option<String>,
    /// Path or identifier of the cover image within the EPUB container.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_image: Option<String>,
}

/// Outlook PST archive metadata.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct PstMetadata {
    /// Total number of email messages found in the PST archive.
    pub message_count: usize,
}

/// Audio/video file metadata.
///
/// Populated from container tags (ID3v2, MP4 atoms, Vorbis comments, etc.) and
/// PCM decode properties. Produced by builds with the `transcription-types` feature.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct AudioMetadata {
    /// Duration in milliseconds derived from the decoded audio stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Audio codec (e.g. "mp3", "aac", "opus", "flac").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    /// Container format (e.g. "mpeg", "mp4", "ogg", "wav").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// Sample rate in Hz after decode (always 16000 when resampled for Whisper).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    /// Number of audio channels (1 = mono, 2 = stereo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u16>,
    /// Audio bitrate in kbps from the source file tags/properties.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate: Option<u32>,
}

/// Aggregate summary of a GeoJSON document.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct GeoJsonMetadata {
    /// The root `type`, or `Unknown`.
    #[serde(rename = "type")]
    pub document_type: String,
    /// The root `name`, possibly truncated.
    #[serde(default)]
    pub name: Option<String>,
    /// Whether `name` was truncated.
    pub name_truncated: bool,
    /// Number of features.
    pub feature_count: u64,
    /// Number of typed geometries.
    pub geometry_count: u64,
    /// Number of `null` geometries.
    pub null_geometry_count: u64,
    /// Number of invalid geometries.
    pub invalid_geometry_count: u64,
    /// Number of invalid features.
    pub invalid_feature_count: u64,
    /// Number of geometries of each type.
    pub geometry_types: GeoJsonGeometryTypes,
    /// Number of feature properties.
    pub property_count: u64,
    /// Distinct property keys, possibly truncated.
    pub property_keys: Vec<String>,
    /// Whether `property_keys` was truncated.
    pub property_keys_truncated: bool,
    /// Number of valid positions.
    pub position_count: u64,
    /// Number of malformed position arrays.
    pub malformed_position_array_count: u64,
    /// Number of empty coordinate arrays.
    pub empty_coordinate_array_count: u64,
    /// `[min_x, min_y, max_x, max_y]` of the valid positions.
    #[serde(default)]
    pub bounds: Option<Vec<f64>>,
    /// Kinds of content the summary omits.
    pub discarded_categories: Vec<String>,
}

/// Number of GeoJSON geometries of each type.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct GeoJsonGeometryTypes {
    /// `Point` geometries.
    #[serde(rename = "Point")]
    pub point: u64,
    /// `MultiPoint` geometries.
    #[serde(rename = "MultiPoint")]
    pub multi_point: u64,
    /// `LineString` geometries.
    #[serde(rename = "LineString")]
    pub line_string: u64,
    /// `MultiLineString` geometries.
    #[serde(rename = "MultiLineString")]
    pub multi_line_string: u64,
    /// `Polygon` geometries.
    #[serde(rename = "Polygon")]
    pub polygon: u64,
    /// `MultiPolygon` geometries.
    #[serde(rename = "MultiPolygon")]
    pub multi_polygon: u64,
    /// `GeometryCollection` geometries.
    #[serde(rename = "GeometryCollection")]
    pub geometry_collection: u64,
    /// `Unknown` geometries.
    #[serde(rename = "Unknown")]
    pub unknown: u64,
}

/// GeoTIFF georeferencing of an image.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct GeoTiffMetadata {
    /// `projected`, `geographic` or `geocentric`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_type: Option<String>,
    /// `pixel_is_area` or `pixel_is_point`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raster_type: Option<String>,
    /// EPSG code of the projected, else geographic, CRS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crs_epsg: Option<u32>,
    /// EPSG code of the projected CRS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_crs_epsg: Option<u32>,
    /// EPSG code of the geographic CRS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geographic_crs_epsg: Option<u32>,
    /// EPSG code of the vertical CRS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_crs_epsg: Option<u32>,
    /// CRS citation text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,
    /// Model units per pixel in x, y and z.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_scale: Option<Vec<f64>>,
    /// Number of tiepoints in the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiepoint_count: Option<u64>,
    /// The first tiepoints, each `[i, j, k, x, y, z]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tiepoints: Option<Vec<Vec<f64>>>,
    /// Row-major 4x4 raster-to-model matrix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transformation: Option<Vec<f64>>,
    /// Model-space extent of the raster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub bounds: Option<GeoTiffBounds>,
}

/// Model-space extent of a georeferenced raster.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct GeoTiffBounds {
    /// The smallest x coordinate.
    pub min_x: f64,
    /// The smallest y coordinate.
    pub min_y: f64,
    /// The largest x coordinate.
    pub max_x: f64,
    /// The largest y coordinate.
    pub max_y: f64,
}

/// Summary of a DXF drawing.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DxfMetadata {
    /// Drawing database version, such as `AC1027`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Drawing code page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_page: Option<String>,
    /// `$INSUNITS` value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<i32>,
    /// `[min_x, min_y, max_x, max_y]` of the drawing extents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Vec<f64>>,
    /// Number of entities.
    pub entity_count: u64,
    /// Number of entities of each type.
    pub entity_types: BTreeMap<String, u64>,
    /// Number of entities on each layer.
    pub layers: BTreeMap<String, u64>,
    /// Number of inserts of each block.
    pub block_references: BTreeMap<String, u64>,
    /// Number of text entities.
    pub text_entity_count: u64,
}

/// Summary of a GPX file.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct GpxMetadata {
    /// GPX schema version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Program that wrote the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// Number of waypoints.
    pub waypoint_count: u64,
    /// Number of routes.
    pub route_count: u64,
    /// Number of tracks.
    pub track_count: u64,
    /// Number of track segments.
    pub track_segment_count: u64,
    /// Number of valid points.
    pub position_count: u64,
    /// Number of points without valid coordinates.
    pub invalid_point_count: u64,
    /// `[min_longitude, min_latitude, max_longitude, max_latitude]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Vec<f64>>,
}

/// Summary of a GML file.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct GmlMetadata {
    /// Local name of the root element.
    pub root_element: String,
    /// Distinct `srsName` values.
    pub reference_systems: Vec<String>,
    /// `srsName` of the envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope_reference_system: Option<String>,
    /// Lower then upper corner of the envelope, in the axis order of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Vec<f64>>,
    /// Number of features.
    pub feature_count: u64,
    /// Number of features of each type.
    pub feature_types: BTreeMap<String, u64>,
    /// Number of geometries of each type.
    pub geometry_types: BTreeMap<String, u64>,
}

/// Summary of an IFC or STEP model.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct IfcMetadata {
    /// Schemas the header declares.
    pub schemas: Vec<String>,
    /// Number of entity instances.
    pub entity_count: u64,
    /// Number of instances of each entity type.
    pub entity_types: BTreeMap<String, u64>,
    /// Declared units.
    pub units: Vec<String>,
    /// Number of spatial structure elements.
    pub spatial_element_count: u64,
    /// Number of building elements.
    pub element_count: u64,
    /// Number of element properties.
    pub property_count: u64,
    /// Number of products.
    pub product_count: u64,
    /// Number of assembly relations.
    pub assembly_count: u64,
}

/// Summary of an IGES model.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct IgesMetadata {
    /// Product identification of the sender.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub product: Option<String>,
    /// File name in the global section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    /// Native system identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// Units flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<String>,
    /// Name of the units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units_name: Option<String>,
    /// Author of the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The author's organization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// Number of entities.
    pub entity_count: u64,
    /// Number of entities of each type.
    pub entity_types: BTreeMap<String, u64>,
    /// Number of text entities.
    pub text_entity_count: u64,
}

/// Extent declared in a shapefile header.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileBounds {
    /// `[min, max]` of x.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<Vec<f64>>,
    /// `[min, max]` of y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<Vec<f64>>,
    /// `[min, max]` of z, for a shape type with z.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<Vec<f64>>,
    /// `[min, max]` of the measure, when the file holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m: Option<Vec<f64>>,
}

/// Geometry summary of a `.shp` file.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileGeometry {
    /// Shape type name.
    pub geometry_type: String,
    /// Number of records.
    pub feature_count: u64,
    /// Number of null shapes.
    pub null_feature_count: u64,
    /// Number of points.
    pub point_count: u64,
    /// Declared extent.
    pub bounds: ShapefileBounds,
}

/// Coordinate reference system named by a `.prj` file.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileCrs {
    /// Kind of system, such as `projected`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Name of the system.
    pub name: String,
    /// EPSG code, when the file states one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epsg: Option<u32>,
}

/// One attribute field of a shapefile layer.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileField {
    /// Field name.
    pub name: String,
    /// Field type name.
    #[serde(rename = "type")]
    pub field_type: String,
    /// Field length in bytes.
    pub length: u64,
    /// Decimal places.
    pub decimals: u32,
}

/// Attribute table of a shapefile layer.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileAttributes {
    /// Number of live records.
    pub record_count: u64,
    /// Number of deleted records.
    pub deleted_record_count: u64,
    /// Attribute fields.
    pub fields: Vec<ShapefileField>,
}

/// One layer of a zipped shapefile bundle.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileLayer {
    /// Name of the `.shp` member.
    pub shp: String,
    /// Name of the `.dbf` member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dbf: Option<String>,
    /// Geometry summary.
    pub geometry: ShapefileGeometry,
    /// Coordinate reference system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub crs: Option<ShapefileCrs>,
    /// Attribute table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub attributes: Option<ShapefileAttributes>,
}

/// Summary of a shapefile: `geometry` for a lone `.shp`, `layers` for a bundle.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ShapefileMetadata {
    /// Geometry summary of a lone `.shp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub geometry: Option<ShapefileGeometry>,
    /// Layers of a zipped bundle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<ShapefileLayer>,
}

/// `values` as a list, or `None` when one is not finite: JSON has no such number, and it would
/// not read back.
// Callers are feature-gated, so a narrow build compiles this with no users. ~keep
#[allow(dead_code)]
pub(crate) fn finite_numbers<const N: usize>(values: [f64; N]) -> Option<Vec<f64>> {
    values.iter().all(|value| value.is_finite()).then(|| values.to_vec())
}

/// `metadata.format` as the JSON a consumer reads.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn format_json(metadata: &Metadata) -> serde_json::Value {
    serde_json::to_value(&metadata.format).expect("format metadata serializes")
}

#[cfg(test)]
mod code_metadata_serde_tests {
    use super::{CodeChunkInfo, CodeMetadata, FormatMetadata};

    /// `FormatMetadata` is internally tagged, so the `Code` variant wraps a named
    /// struct (`CodeMetadata`) — a newtype variant wrapping a `Vec` cannot be
    /// serialized under internal tagging (serde errors: "cannot serialize tagged
    /// newtype variant ... containing a sequence"). This guards that regression.
    #[test]
    fn code_variant_round_trips_through_json() {
        let value = FormatMetadata::Code(CodeMetadata {
            chunks: vec![CodeChunkInfo {
                text: "fn main() {}".to_string(),
                context_path: vec!["main".to_string()],
                node_types: vec!["function_item".to_string()],
                byte_start: 0,
                byte_end: 12,
            }],
            data: None,
        });

        let json = serde_json::to_string(&value).expect("Code metadata must serialize");
        assert!(
            json.contains("\"format_type\":\"code\""),
            "internal tag present: {json}"
        );
        assert!(json.contains("\"chunks\""), "chunks field present: {json}");

        let back: FormatMetadata = serde_json::from_str(&json).expect("Code metadata must deserialize");
        let FormatMetadata::Code(CodeMetadata { chunks, .. }) = back else {
            panic!("expected Code variant after round-trip");
        };
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].node_types, vec!["function_item".to_string()]);
    }
}

#[cfg(all(test, feature = "api"))]
mod format_metadata_schema_tests {
    use super::FormatMetadata;
    use serde_json::Value;
    use utoipa::{PartialSchema, ToSchema};

    #[test]
    fn format_metadata_branches_require_distinct_wire_tags() {
        let schema = serde_json::to_value(FormatMetadata::schema()).expect("schema must serialize");
        let text = serde_json::to_value(FormatMetadata::default()).expect("text metadata must serialize");
        let branches = schema["oneOf"].as_array().expect("oneOf branches");
        let mapping = schema["discriminator"]["mapping"]
            .as_object()
            .expect("discriminator mapping");
        assert_eq!(schema["discriminator"]["propertyName"], "format_type");
        assert_eq!(text["format_type"], "text");

        let mut schemas = Vec::new();
        FormatMetadata::schemas(&mut schemas);
        let components: std::collections::BTreeMap<_, _> = schemas
            .into_iter()
            .map(|(name, schema)| (name, serde_json::to_value(schema).expect("component must serialize")))
            .collect();

        let mut tags = std::collections::BTreeSet::new();
        let mut references = std::collections::BTreeSet::new();
        let mut text_matches = Vec::new();
        for branch in branches {
            let reference = branch["$ref"].as_str().expect("named union member");
            assert!(references.insert(reference), "duplicate union member {reference}");
            let name = reference
                .strip_prefix("#/components/schemas/")
                .expect("component reference");
            let wrapper = components.get(name).expect("registered tagged component");
            let parts = wrapper["allOf"].as_array().expect("tagged branch");
            let original = parts[0]["$ref"].as_str().expect("metadata component reference");
            let original_name = original
                .strip_prefix("#/components/schemas/")
                .expect("original reference");
            assert!(
                components.contains_key(original_name),
                "original component must remain registered"
            );
            let constraint = &parts[1];
            assert!(
                constraint["required"]
                    .as_array()
                    .expect("required fields")
                    .contains(&Value::from("format_type"))
            );
            let allowed = constraint["properties"]["format_type"]["enum"]
                .as_array()
                .expect("allowed tags");
            for tag in allowed {
                let tag = tag.as_str().expect("string tag");
                assert!(tags.insert(tag.to_string()), "duplicate tag {tag}");
                assert_eq!(mapping.get(tag).and_then(Value::as_str), Some(reference));
            }
            // Even if text fields satisfy another component's schema, the tag
            // constraint prevents that component from matching.
            if allowed.contains(&text["format_type"]) {
                text_matches.push(original);
            }
        }
        assert_eq!(tags.len(), mapping.len(), "every discriminator tag has a branch");
        assert_eq!(text_matches, ["#/components/schemas/TextMetadata"]);
        assert_eq!(mapping["ifc"], mapping["step"]);
        assert!(tags.contains("ifc") && tags.contains("step"));
    }
}

#[cfg(test)]
mod binding_value_serde_tests {
    use super::{ImageDimensions, KeyValueAttribute, MarkdownCodeBlock, MarkdownLink, TextMetadata};
    use serde_json::json;

    #[cfg(feature = "api")]
    fn assert_named_object_schema<T: utoipa::PartialSchema>(fields: &[(&str, &str)]) {
        let schema = serde_json::to_value(T::schema()).expect("schema must serialize");
        assert_eq!(schema["type"], "object");

        let mut required: Vec<String> = schema["required"]
            .as_array()
            .expect("required must be an array")
            .iter()
            .map(|value| value.as_str().expect("required entry must be a string").to_string())
            .collect();
        required.sort();
        let mut expected_required: Vec<String> = fields.iter().map(|(name, _)| (*name).to_string()).collect();
        expected_required.sort();
        assert_eq!(required, expected_required);

        for (name, expected_type) in fields {
            assert_eq!(schema["properties"][*name]["type"], *expected_type, "field {name} type");
        }
    }

    #[cfg(feature = "api")]
    #[test]
    fn should_describe_binding_dtos_as_named_object_schemas() {
        assert_named_object_schema::<MarkdownLink>(&[("text", "string"), ("url", "string")]);
        assert_named_object_schema::<MarkdownCodeBlock>(&[("language", "string"), ("code", "string")]);
        assert_named_object_schema::<KeyValueAttribute>(&[("key", "string"), ("value", "string")]);
        assert_named_object_schema::<ImageDimensions>(&[("width", "integer"), ("height", "integer")]);
    }

    #[test]
    fn should_serialize_markdown_link_and_code_block_as_named_objects() {
        let link = MarkdownLink {
            text: "Xberg".into(),
            url: "https://xberg.io".into(),
        };
        let code_block = MarkdownCodeBlock {
            language: "rust".into(),
            code: "fn main() {}".into(),
        };
        let metadata = TextMetadata {
            line_count: 4,
            word_count: 7,
            character_count: 42,
            headers: None,
            links: Some(vec![link.clone()]),
            code_blocks: Some(vec![code_block.clone()]),
        };

        assert_eq!(
            serde_json::to_value(&link).expect("link must serialize"),
            json!({"text": "Xberg", "url": "https://xberg.io"})
        );
        assert_eq!(
            serde_json::to_value(&code_block).expect("code block must serialize"),
            json!({"language": "rust", "code": "fn main() {}"})
        );
        assert_eq!(
            serde_json::to_value(metadata).expect("metadata must serialize"),
            json!({
                "line_count": 4,
                "word_count": 7,
                "character_count": 42,
                "links": [{"text": "Xberg", "url": "https://xberg.io"}],
                "code_blocks": [{"language": "rust", "code": "fn main() {}"}]
            })
        );
    }

    #[test]
    fn should_still_accept_legacy_positional_array_for_markdown_link_and_code_block() {
        let expected_link = MarkdownLink {
            text: "Xberg".into(),
            url: "https://xberg.io".into(),
        };
        let expected_code_block = MarkdownCodeBlock {
            language: "rust".into(),
            code: "fn main() {}".into(),
        };

        let link: MarkdownLink =
            serde_json::from_value(json!(["Xberg", "https://xberg.io"])).expect("legacy link array must deserialize");
        let code_block: MarkdownCodeBlock =
            serde_json::from_value(json!(["rust", "fn main() {}"])).expect("legacy code block array must deserialize");
        assert_eq!(link, expected_link);
        assert_eq!(code_block, expected_code_block);

        let legacy = json!({
            "line_count": 4,
            "word_count": 7,
            "character_count": 42,
            "links": [["Xberg", "https://xberg.io"]],
            "code_blocks": [["rust", "fn main() {}"]]
        });
        let metadata: TextMetadata = serde_json::from_value(legacy).expect("legacy metadata must deserialize");
        assert_eq!(metadata.links, Some(vec![expected_link]));
        assert_eq!(metadata.code_blocks, Some(vec![expected_code_block]));
    }

    #[test]
    fn should_serialize_key_value_attribute_and_image_dimensions_as_named_objects() {
        let attribute = KeyValueAttribute {
            key: "role".into(),
            value: "button".into(),
        };
        let dimensions = ImageDimensions {
            width: 640,
            height: 480,
        };

        assert_eq!(
            serde_json::to_value(attribute).expect("attribute must serialize"),
            json!({"key": "role", "value": "button"})
        );
        assert_eq!(
            serde_json::to_value(dimensions).expect("dimensions must serialize"),
            json!({"width": 640, "height": 480})
        );
    }

    #[test]
    fn should_still_accept_legacy_positional_array_for_attribute_and_dimensions() {
        let attribute: KeyValueAttribute =
            serde_json::from_value(json!(["role", "button"])).expect("legacy attribute array must deserialize");
        let dimensions: ImageDimensions =
            serde_json::from_value(json!([640, 480])).expect("legacy dimensions array must deserialize");
        let named_attribute: KeyValueAttribute = serde_json::from_value(json!({"key": "role", "value": "button"}))
            .expect("named attribute must deserialize");
        let named_dimensions: ImageDimensions = serde_json::from_value(json!({"width": 640, "height": 480}))
            .expect("named image dimensions must deserialize");

        assert_eq!(attribute.key, "role");
        assert_eq!(attribute.value, "button");
        assert_eq!(dimensions.width, 640);
        assert_eq!(dimensions.height, 480);
        assert_eq!(named_attribute, attribute);
        assert_eq!(named_dimensions, dimensions);
    }
}

#[cfg(test)]
mod additional_serde_tests {
    use super::Metadata;
    use serde_json::json;
    use std::borrow::Cow;

    #[test]
    fn should_serialize_additional_in_sorted_key_order() {
        let mut metadata = Metadata::default();
        for (key, value) in [("zeta", 3), ("alpha", 1), ("mid", 2), ("beta", 4)] {
            metadata.additional.insert(Cow::Borrowed(key), json!(value));
        }

        let serialized = serde_json::to_string(&metadata).expect("metadata serializes");
        assert!(
            serialized.contains(r#""additional":{"alpha":1,"beta":4,"mid":2,"zeta":3}"#),
            "additional keys must be sorted, got {serialized}"
        );

        let round_trip: Metadata = serde_json::from_str(&serialized).expect("metadata deserializes");
        assert_eq!(round_trip.additional.len(), 4);
        assert_eq!(round_trip.additional.get("mid"), Some(&json!(2)));
    }
}

#[cfg(test)]
mod record_created_at_tests {
    use super::Metadata;

    #[test]
    fn should_keep_text_that_is_not_a_date_under_source_date() {
        let cases = [
            (Some("2026-01-02T03:04:05"), Some("2026-01-02T03:04:05Z"), None),
            (Some("2023"), None, Some("2023")),
            (Some("  "), None, None),
            (None, None, None),
        ];
        for (raw, created_at, source_date) in cases {
            let mut metadata = Metadata::default();
            metadata.record_created_at(raw);
            assert_eq!(metadata.created_at.as_deref(), created_at, "{raw:?}");
            assert_eq!(
                metadata.additional.get("source_date").and_then(|value| value.as_str()),
                source_date,
                "{raw:?}"
            );
        }
    }
}

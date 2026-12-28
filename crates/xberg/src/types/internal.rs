//! Internal flat document representation.
//!
//! This module provides the internal DTO that all extractors output. It is a flat,
//! append-only structure optimized for extraction performance. The public
//! [`DocumentStructure`](super::document_structure::DocumentStructure) tree and
//! relationship graph are derived from this in a post-processing step.
//!
//! # Design
//!
//! - **Flat `Vec<InternalElement>`**: Cache-friendly, append-only during extraction
//! - **Relationships stored separately**: Keeps element iteration compact
//! - **Optional container markers**: `ListStart`/`ListEnd` etc. improve tree derivation
//!   when present; depth-based heuristics used as fallback
//! - **OCR elements unified**: OCR text is just another element kind, not a parallel structure
//! - **Blake3 IDs**: Deterministic, collision-resistant identifiers

use ahash::AHashMap;
use serde::{Deserialize, Serialize};

pub use super::coordinate_frame::{OcrPageCoordinateFrame, PdfPageCoordinateFrame};
use super::document_structure::{ContentLayer, TextAnnotation};
use super::extraction::BoundingBox;
use super::metadata::Metadata;
use super::ocr_elements::{OcrBoundingGeometry, OcrConfidence, OcrElementLevel, OcrRotation};
use super::tables::Table;
use crate::types::ExtractedImage;

#[cfg(any(
    feature = "pdf",
    all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm"))
))]
pub(crate) mod table_grid;

mod element_id;
pub use element_id::InternalElementId;

/// Attribute key under which the resolved DOCX paragraph style name (`w:pStyle` ->
/// `styles.xml` `w:name`, walking `w:basedOn`) is exposed on `Element.metadata.additional`.
/// Plain output leaves it out: it describes the paragraph, it is not text of the paragraph.
pub(crate) const STYLE_NAME_ATTRIBUTE: &str = "style_name";

/// Marks an empty paragraph that stands for a thematic break (`<hr>`). Markdown and Djot write the
/// break; plain output and the document structure hold nothing for it.
pub(crate) const THEMATIC_BREAK_ATTRIBUTE: &str = "xberg:internal:thematic-break";
/// The state of a list item's task checkbox: `checked` or `unchecked`.
pub(crate) const TASK_STATE_ATTRIBUTE: &str = "xberg:internal:task-state";
/// The title of the picture an image element stands for.
pub(crate) const IMAGE_TITLE_ATTRIBUTE: &str = "xberg:internal:image-title";

/// The one-based heading level the source declares, on a heading whose `level` was capped at 6.
pub(crate) const SOURCE_HEADING_LEVEL_ATTRIBUTE: &str = "source_heading_level";
pub(crate) const MARKDOWN_PLAIN_TEXT_ATTRIBUTE: &str = "xberg:internal:markdown-plain-text";
pub(crate) const MARKDOWN_ROW_LINES_ATTRIBUTE: &str = "xberg:internal:markdown-row-lines";
/// Marks a paragraph, list item or table whose `\n` (in its text or its cells) are hard line
/// breaks the source asked for, which renderers keep instead of folding into spaces.
pub(crate) const HARD_LINE_BREAKS_ATTRIBUTE: &str = "xberg:internal:hard-line-breaks";
/// Marks a paragraph whose line breaks Markdown output keeps as soft breaks; a blank line ends the paragraph.
pub(crate) const MARKDOWN_LINE_BREAKS_ATTRIBUTE: &str = "xberg:internal:markdown-line-breaks";
/// Marks a PDF formula element whose text is the TeX the native math rebuild wrote, not the
/// glyphs of its text layer.
pub(crate) const NATIVE_MATH_FORMULA_ATTRIBUTE: &str = "xberg:internal:native-math-formula";
pub(crate) const MARKDOWN_IMAGE_REFERENCE_ATTRIBUTE: &str = "xberg:internal:markdown-image-reference";
pub(crate) const RETAINED_FURNITURE_RENDER_ATTRIBUTE: &str = "xberg:internal:render-retained-furniture";
/// Marks a raw block that HTML output writes as it is. Only the pipeline sets it; every other raw
/// block is escaped.
pub(crate) const VERBATIM_HTML_ATTRIBUTE: &str = "xberg:internal:verbatim-html";
/// The text the heading map counts for an OCR element of a merged page, one line for each line of the
/// element: the first read's text where the second read reworded it, empty where only the second read
/// holds the element. An element without it counts its own text.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
pub(crate) const OCR_HEADING_TEXT_ATTRIBUTE: &str = "xberg:internal:ocr-heading-text";

const SUPPRESS_IMAGE_OCR_RENDER_ATTRIBUTE: &str = "xberg:internal:suppress-image-ocr-render";

/// Attribute key of an anchor for the OCR text of a picture; the value is the index of the
/// picture in `InternalDocument::images`.
const IMAGE_OCR_TEXT_ANCHOR_ATTRIBUTE: &str = "xberg:internal:image-ocr-text-anchor";

/// Attribute key carrying a `ListItem` element's literal source marker text
/// (e.g. `"B."`, `"(a)"`, `"iv."`), when the extractor recovered one.
///
/// Deliberately a generic attribute rather than a field on
/// [`ElementKind::ListItem`]: `ElementKind` derives `Copy` and is matched *by
/// value* (`match elem.kind { .. }`) throughout the renderers and the
/// structure-tree derivation step. A `String`-bearing field there would
/// silently drop the `Copy` derive and break every one of those call sites
/// across the crate. Routing the label through the existing attribute bag
/// keeps `ElementKind` unchanged and, unlike
/// [`SUPPRESS_IMAGE_OCR_RENDER_ATTRIBUTE`], is intentionally left out of the
/// [`public_attributes`](InternalElement::public_attributes) filter, so it
/// also reaches the public `DocumentStructure` tree via
/// `DocumentNode::attributes` with no change needed in `extraction::derive`.
pub(crate) const LIST_ITEM_SOURCE_LABEL_ATTRIBUTE: &str = "list_marker";

/// Attribute key carrying the measured dominant font size (in points) that the PDF
/// structure pipeline computed, stamped by `pdf::structure::assembly::push_paragraph_element`.
///
/// Internal-only plumbing, unlike [`LIST_ITEM_SOURCE_LABEL_ATTRIBUTE`]: filtered out of
/// [`public_attributes`](InternalElement::public_attributes) alongside
/// [`SUPPRESS_IMAGE_OCR_RENDER_ATTRIBUTE`]. Distinct from the OCR-only, public
/// `HOCR_FONT_SIZE_ATTRIBUTE` (`ocr::hocr_parser`), gated under `feature = "ocr"` and thus
/// unusable from a bare `pdf` build.
const MEASURED_FONT_SIZE_ATTRIBUTE: &str = "xberg:internal:font-size-pt";

/// JSON `{table, row, col}` on a table a legacy `.doc` nests in a cell: the
/// `InternalDocument::tables` index of the table holding it and the cell. The
/// words are also in that cell's text.
pub(crate) const DOC_NESTED_TABLE_PARENT_ATTRIBUTE: &str = "xberg:internal:doc-nested-table-parent";

pub(crate) const NATIVE_TABLE_GRID_ATTRIBUTE: &str = "xberg:internal:native-table-grid";

/// Set on an admonition element whose text is a body an extractor wrote, as opposed to the
/// label `push_admonition` stores there. A body can equal its label (`.. note:: note`), so
/// the text cannot tell the two apart.
pub(crate) const ADMONITION_BODY_ATTRIBUTE: &str = "xberg:internal:admonition-body";

/// Set on a Markdown paragraph or list item that holds images in its sentence: a JSON
/// [`MarkdownInlineImages`], read by the renderings that write an image in place.
pub(crate) const MARKDOWN_INLINE_IMAGES_ATTRIBUTE: &str = "xberg:internal:markdown-inline-images";

/// Set on the block that stands for an image which [`MARKDOWN_INLINE_IMAGES_ATTRIBUTE`] on a
/// later element already writes in place.
pub(crate) const MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE: &str = "xberg:internal:markdown-image-in-sentence";

/// Set on a paragraph whose whole text is the placeholder `![alt](url)` of one picture: a JSON
/// [`MarkdownInlineImage`], so that a writer that escapes text writes a picture.
pub(crate) const PICTURE_PLACEHOLDER_ATTRIBUTE: &str = "xberg:internal:picture-placeholder";

/// Where an image stands in [`MarkdownInlineImages::text`]. A noncharacter, so no document
/// uses it for text.
pub(crate) const INLINE_IMAGE_MARK: char = '\u{FDD8}';

/// The text of an element with one [`INLINE_IMAGE_MARK`] per image it holds, and the images
/// in the order of the marks.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct MarkdownInlineImages {
    pub(crate) text: String,
    pub(crate) images: Vec<MarkdownInlineImage>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct MarkdownInlineImage {
    pub(crate) alt: String,
    pub(crate) url: String,
    /// The `InternalDocument::images` index of a picture decoded from a data URI, which `url`
    /// then names as a file.
    pub(crate) picture: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    /// The address and title of a link around the picture alone, which no text annotation can say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) link: Option<(String, Option<String>)>,
}

/// The name of the annotation over a `![alt](url)` in a table cell, whose value is the JSON
/// [`MarkdownInlineImage`] of the picture: a cell has no attribute to hold it.
const PICTURE_ANNOTATION: &str = "xberg.picture";

/// The annotation that makes the renderings write `picture` in place of the text it covers.
#[cfg(feature = "html")]
pub(crate) fn picture_annotation(picture: &MarkdownInlineImage) -> super::document_structure::AnnotationKind {
    super::document_structure::AnnotationKind::Custom {
        name: PICTURE_ANNOTATION.to_string(),
        value: Some(serde_json::to_string(picture).expect("a picture is always serialisable")),
    }
}

/// The picture of a [`picture_annotation`].
pub(crate) fn annotated_picture(kind: &super::document_structure::AnnotationKind) -> Option<MarkdownInlineImage> {
    let super::document_structure::AnnotationKind::Custom { name, value } = kind else {
        return None;
    };
    (name == PICTURE_ANNOTATION)
        .then(|| value.as_deref().and_then(|value| serde_json::from_str(value).ok()))
        .flatten()
}

/// The name of the annotation over an inline tag the caller asked to keep. Markdown and Djot
/// write the text it covers as it stands.
const RAW_INLINE_ANNOTATION: &str = "xberg.raw-inline";

/// The name of the annotation beside the underline of an `<ins>`, which Djot has a mark for.
const INSERTED_ANNOTATION: &str = "xberg.inserted";

#[cfg(feature = "html")]
pub(crate) fn raw_inline_annotation() -> super::document_structure::AnnotationKind {
    super::document_structure::AnnotationKind::Custom {
        name: RAW_INLINE_ANNOTATION.to_string(),
        value: None,
    }
}

#[cfg(feature = "html")]
pub(crate) fn inserted_annotation() -> super::document_structure::AnnotationKind {
    super::document_structure::AnnotationKind::Custom {
        name: INSERTED_ANNOTATION.to_string(),
        value: None,
    }
}

pub(crate) fn is_raw_inline_annotation(kind: &super::document_structure::AnnotationKind) -> bool {
    matches!(kind, super::document_structure::AnnotationKind::Custom { name, .. } if name == RAW_INLINE_ANNOTATION)
}

pub(crate) fn is_inserted_annotation(kind: &super::document_structure::AnnotationKind) -> bool {
    matches!(kind, super::document_structure::AnnotationKind::Custom { name, .. } if name == INSERTED_ANNOTATION)
}

/// The HTML that a raw-inline annotation over `span` writes. A span that no longer reads as
/// markup, as after its text was rewritten, is written as text.
pub(crate) fn raw_inline<'t>(span: &'t str, kind: &super::document_structure::AnnotationKind) -> Option<&'t str> {
    (is_raw_inline_annotation(kind) && span.starts_with('<') && span.ends_with('>')).then_some(span)
}

/// A raw-inline span as the Markdown writer spells it: a line end or a `|` would end the heading
/// or the table cell around the tag.
pub(crate) fn raw_inline_markdown(html: &str) -> String {
    html.replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .replace('|', "&#124;")
}

/// Set on an admonition element whose body is the block elements that follow it, as a
/// Markdown alert's is.
pub(crate) const ADMONITION_BLOCKS_ATTRIBUTE: &str = "xberg:internal:admonition-blocks";

/// The number of such admonitions whose body an element belongs to.
pub(crate) const ADMONITION_DEPTH_ATTRIBUTE: &str = "xberg:internal:admonition-depth";

/// Set on a KML data field element (`Data`, `SimpleData` or `SimpleField`). Its `name` attribute is
/// the name of the field, and the structured renderers write it whatever it reads like. The namespace
/// that decides this is not kept on the element, so the XML extractor records the decision.
pub(crate) const KML_FIELD_NAME_ATTRIBUTE: &str = "xberg:internal:kml-field-name";

#[cfg_attr(alef, alef(skip))]
/// The internal flat document representation.
///
/// All extractors output this structure. It is converted to the public
/// [`ExtractedDocument`](super::extraction::ExtractedDocument) and
/// [`DocumentStructure`](super::document_structure::DocumentStructure) in the pipeline.
///
/// Implements `Serialize`/`Deserialize` so that foreign-language plugin implementations
/// (Python, TypeScript, Ruby, etc.) can construct and return this type via JSON at the
/// FFI/trait-bridge boundary.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InternalDocument {
    /// All elements in reading order. Append-only during extraction.
    pub elements: Vec<InternalElement>,

    /// Relationships between elements (source index → target).
    /// Stored separately from elements for cache-friendly iteration.
    pub relationships: Vec<Relationship>,

    /// Source format identifier (e.g., "pdf", "docx", "html", "markdown").
    pub source_format: String,

    /// Document-level metadata (title, author, dates, etc.).
    pub metadata: Metadata,

    /// Extracted images (binary data). Referenced by index from `ElementKind::Image`.
    pub images: Vec<ExtractedImage>,

    /// Extracted tables (structured data). Referenced by index from `ElementKind::Table`.
    pub tables: Vec<Table>,

    /// Node/edge graphs recovered from vector diagrams in the source.
    ///
    /// Populated by extractors that can read diagram geometry deterministically
    /// (SVG today). The `dot` renderer turns these into Graphviz DOT; every
    /// other renderer ignores them, so the field only ever adds output.
    #[serde(default)]
    pub diagrams: Vec<super::diagram::DiagramGraph>,

    /// URIs/links discovered during extraction (hyperlinks, image refs, citations, etc.).
    pub uris: Vec<super::uri::ExtractedUri>,

    /// Number of URIs [`InternalDocument::push_uri`] refused because `uris` was
    /// already at the per-document `MAX_URIS` cap.
    ///
    /// Not part of the plugin-bridge wire format: a foreign plugin deserializes
    /// straight into `uris` and never goes through the cap, so it has nothing to
    /// report here. `derive_extraction_result` turns a non-zero count into a
    /// `ProcessingWarning` (#76).
    #[serde(skip)]
    pub uris_dropped: usize,

    /// Archive children: fully-extracted results for files within an archive.
    ///
    /// Only populated by archive extractors (ZIP, TAR, 7z, GZIP) when recursive
    /// extraction is enabled. Each entry contains the full `ExtractedDocument` for
    /// a child file that was extracted through the public pipeline.
    pub children: Option<Vec<crate::types::ArchiveEntry>>,

    /// MIME type of the source document (e.g., "application/pdf", "text/html").
    pub mime_type: String,

    /// Non-fatal warnings collected during extraction.
    pub processing_warnings: Vec<crate::types::ProcessingWarning>,

    /// Structured OCR backend failures collected while extracting PDF pages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ocr_page_failures: Vec<crate::types::OcrPageFailure>,

    /// PDF annotations (links, highlights, notes).
    pub annotations: Option<Vec<crate::types::annotations::PdfAnnotation>>,

    /// Pre-built per-page content (set by extractors that track page boundaries natively).
    ///
    /// When populated, `derive_extraction_result` uses this directly instead of
    /// attempting to reconstruct pages from element-level page numbers.
    pub prebuilt_pages: Option<Vec<crate::types::PageContent>>,

    /// Pages whose prebuilt text an OCR route wrote; only these are re-rendered as plain. Not on the wire.
    /// A plugin result fills it from the OCR extraction method or a page's `ocr_confidence`.
    #[serde(skip)]
    pub ocr_text_pages: Vec<u32>,

    /// The content of a plugin result, which has no elements. Only
    /// `From<ExtractedDocument>` sets it for a plugin; no built-in extractor does. It is the
    /// plain `content`, and the formatted content when the requested format matches
    /// `metadata.output_format`. Not on the wire.
    #[doc(hidden)]
    #[serde(skip)]
    pub supplied_content: Option<String>,

    /// Pre-built OCR element list (set by extractors that have direct access to
    /// bounding-box element data alongside a separately produced coherent text).
    ///
    /// When populated, `derive_extraction_result` uses this directly instead of
    /// reconstructing `OcrElement`s from `OcrText` `InternalElement`s. This lets
    /// the image extractor carry Tesseract/paddle-ocr bounding-box metadata without
    /// injecting raw word tokens into the element list (which would otherwise corrupt
    /// `render_plain` and page content — issue #706).
    pub prebuilt_ocr_elements: Option<Vec<crate::types::ocr_elements::OcrElement>>,

    /// LLM usage records accumulated during extraction (e.g., VLM OCR per page).
    ///
    /// Populated by extractors that call LLM-backed backends (VLM OCR).
    /// `derive_extraction_result` transfers this to `ExtractedDocument.llm_usage`.
    pub llm_usage: Option<Vec<crate::types::LlmUsage>>,

    /// Track-changes revisions embedded in the source document.
    ///
    /// Set by format-specific extractors (DOCX, ODT, …) that parse
    /// change-tracking markup. `derive_extraction_result` transfers this
    /// directly to `ExtractedDocument.revisions`.
    pub revisions: Option<Vec<crate::types::revisions::DocumentRevision>>,

    /// PDF form fields extracted from AcroForm or XFA-based forms.
    ///
    /// Set by the PDF extractor when `pdf_options.extract_form_fields = true`.
    /// `derive_extraction_result` transfers this directly to `ExtractedDocument.form_fields`.
    pub form_fields: Vec<crate::types::PdfFormField>,

    /// Mathematical formulas recognized during layout-guided OCR.
    ///
    /// Set by the OCR pipeline (per-page formulas, renumbered to document pages).
    /// `derive_extraction_result` transfers this directly to `ExtractedDocument.formulas`.
    pub formulas: Vec<crate::types::Formula>,

    /// Formulas that stay inside the text they came from.
    ///
    /// A table cell keeps its equation in the cell, and an HWP sentence keeps
    /// its equation in the sentence, so neither can become an element without
    /// changing that text. They are still formulas of the document.
    ///
    /// Kept apart from `formulas` because that field holds what the OCR
    /// pipeline produced, and `derive_extraction_result` treats an OCR entry as
    /// a second representation of an element. An entry here is not.
    #[serde(skip)]
    pub recorded_formulas: Vec<crate::types::Formula>,

    /// Set on a document an OCR route built from its own page structure, which is kept as
    /// built and takes its page ranges from its own pages.
    #[serde(skip)]
    pub adopted_ocr_document: bool,

    /// Picture text the pipeline left out of prebuilt pages because the output format's renderer
    /// keeps none of it, as `[page number, text]` pairs. A render that falls back to plain text
    /// writes it back.
    #[serde(skip)]
    pub withheld_picture_text: Option<serde_json::Value>,

    /// The full source-code analysis result, published as
    /// `ExtractedDocument::code_intelligence`.
    #[serde(skip)]
    pub code_intelligence: Option<serde_json::Value>,

    /// When `true`, image OCR results are rendered as plain text without the
    /// `![...](...)` markdown placeholder. Set by the pipeline from
    /// `ImageExtractionConfig.ocr_text_only`.
    #[serde(skip)]
    pub ocr_text_only: bool,

    /// When `true` and `ocr_text_only` is `false`, append the OCR text after
    /// the image placeholder in the rendered output. Set by the pipeline from
    /// `ImageExtractionConfig.append_ocr_text`.
    #[serde(skip)]
    pub append_ocr_text: bool,

    /// When `true` (the default), Markdown rendering backslash-escapes
    /// CommonMark-significant characters (`_[]()*=-#`) so the output round-trips
    /// safely through a CommonMark parser. When `false`, those escapes are
    /// stripped so prose reads identically to the already-unescaped text used in
    /// table cells. Set by the pipeline from `ExtractionConfig::escape_markdown`.
    #[serde(skip)]
    pub escape_markdown: bool,

    /// ~keep When `true`, Markdown rendering preserves watermark text such as arXiv
    /// identifiers. Set by the pipeline from `ContentFilterConfig::include_watermarks`.
    #[serde(skip)]
    pub include_watermarks: bool,

    /// Page marker format (with `{page_num}` placeholder) when
    /// `PageConfig::insert_page_markers` is enabled, `None` otherwise. Set by
    /// the pipeline. Renderers use it to emit page markers verbatim instead of
    /// escaping or stripping them.
    #[serde(skip)]
    pub page_marker_format: Option<String>,

    /// Page or slide numbers in extraction order, including pages without elements.
    /// Page markers fall back to `PageBreak` elements when this list is empty.
    /// Survives JSON round trips and defaults to empty for older documents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub page_numbers: Vec<u32>,

    /// When `true`, Markdown rendering inserts a `[TABLE:{table_id}]` marker
    /// immediately before each table's rendered Markdown block. Set by the
    /// pipeline from `ExtractionConfig::table_anchors`. Defaults to `false`.
    #[serde(skip)]
    pub table_anchors: bool,

    /// The markup choices of the Markdown and Djot renderers. Set by an extractor whose source
    /// options name them; the default changes nothing.
    #[serde(skip)]
    pub render_settings: super::render_settings::RenderSettings,

    /// Typed per-page PDF MediaBox coordinate frames, folded into
    /// `Metadata::additional["pdf_page_coordinate_frames"]` when the result is derived.
    /// Not carried on the plugin-bridge JSON wire (`#[serde(skip)]`); the additional key
    /// remains the wire shape through 2.0.
    #[serde(skip)]
    pub pdf_page_coordinate_frames: Vec<PdfPageCoordinateFrame>,

    /// Typed per-page OCR processed-raster coordinate frames, folded into
    /// `Metadata::additional["ocr_page_coordinate_frames"]` when the result is derived.
    /// Not carried on the plugin-bridge JSON wire (`#[serde(skip)]`); the additional key
    /// remains the wire shape through 2.0.
    #[serde(skip)]
    pub ocr_page_coordinate_frames: Vec<OcrPageCoordinateFrame>,

    /// This OCR page's authoritative processed-raster coordinate frame, captured before
    /// the page-local metadata it comes from is discarded (GH#1645). `#[serde(skip)]` for
    /// the same reason as the fields above -- it never crosses the plugin-bridge JSON wire
    /// format -- and is folded into the typed result fields and `Metadata::additional` once
    /// the page document is final. `None` for every non-OCR document, and for an OCR'd page
    /// whose render raster was degenerate (0x0).
    #[serde(skip)]
    #[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
    pub ocr_coordinate_frame: Option<OcrPageCoordinateFrame>,

    /// Set by an OCR backend when detected tables claimed every text element of this page
    /// (#1571), so the page text holds only lines the tables already carry. Never crosses the
    /// plugin-bridge JSON wire format.
    #[serde(skip)]
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub ocr_text_claimed_by_tables: bool,

    /// The words of each line of the hOCR read this document comes from, with their boxes. All lines are of
    /// one page: a read of more pages holds those of its first page. A line whose words a table took stays
    /// here, and a page merged from two reads holds the lines it takes from either. The second read of a
    /// scan without binarization writes the lines it changes or adds here too. A reader keys a line by its
    /// words, so a line that any other edit changed matches no read. Empty for every other document. Never
    /// crosses the plugin-bridge JSON wire format.
    #[serde(skip)]
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub ocr_word_lines: Vec<Vec<OcrWordBox>>,

    /// Set by an OCR backend when the dictionary filter judged a line of the read. `ocr_word_lines` can
    /// then lack a line of the page, so no reader may take them as all lines. The backend sets it on each
    /// call, from a cache or not. Never crosses the plugin-bridge JSON wire format. ~keep
    #[serde(skip)]
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub ocr_word_lines_filtered: bool,
}

impl From<crate::types::extraction::ExtractedDocument> for InternalDocument {
    /// Conversion used at FFI/trait-bridge boundaries where a foreign-language plugin
    /// returns the public `ExtractedDocument` shape but the canonical Rust trait
    /// signature requires an `InternalDocument`. The text content is stashed in
    /// `supplied_content` so the pipeline returns it verbatim instead of trying
    /// to re-render from a non-existent element tree.
    ///
    /// Every field with an exact `InternalDocument` destination is carried over. The
    /// conversion is still lossy for the derived-only parts of the public shape — the
    /// flat element list, the relationship graph, and `DocumentStructure` cannot be
    /// reconstructed from `ExtractedDocument`, which is why `supplied_content`
    /// carries the text.
    fn from(result: crate::types::extraction::ExtractedDocument) -> Self {
        let extraction_method = result.extraction_method;
        let mut doc = Self::new(result.mime_type.as_ref());
        doc.mime_type = result.mime_type.into_owned();
        doc.metadata = result.metadata;
        let legacy = super::coordinate_frame::legacy_coordinate_frames(&doc.metadata);
        doc.pdf_page_coordinate_frames = result.pdf_page_coordinate_frames;
        if doc.pdf_page_coordinate_frames.is_empty() {
            doc.pdf_page_coordinate_frames = legacy.1;
        }
        doc.ocr_page_coordinate_frames = result.ocr_page_coordinate_frames;
        if doc.ocr_page_coordinate_frames.is_empty() {
            doc.ocr_page_coordinate_frames = legacy.0;
        }
        super::coordinate_frame::dual_write_coordinate_frames(
            &mut doc.metadata,
            &doc.ocr_page_coordinate_frames,
            &doc.pdf_page_coordinate_frames,
        );
        if let Some(extraction_method) = extraction_method {
            doc.metadata.additional.insert(
                std::borrow::Cow::Borrowed(super::metadata_keys::EXTRACTION_METHOD),
                serde_json::Value::String(extraction_method.as_str().to_string()),
            );
        }
        doc.tables = result.tables.into_iter().map(std::sync::Arc::unwrap_or_clone).collect();
        doc.images = result.images;
        doc.uris = result.uris;
        doc.children = Some(result.children).filter(|children| !children.is_empty());
        doc.annotations = Some(result.annotations).filter(|annotations| !annotations.is_empty());
        doc.processing_warnings = result.processing_warnings;
        doc.ocr_page_failures = result.ocr_page_failures;
        doc.llm_usage = Some(result.llm_usage).filter(|usage| !usage.is_empty());
        let ocr_method = matches!(extraction_method, Some(crate::types::extraction::ExtractionMethod::Ocr));
        if !result.pages.is_empty() {
            doc.ocr_text_pages = result
                .pages
                .iter()
                .filter(|page| ocr_method || page.ocr_confidence.is_some())
                .map(|page| page.page_number)
                .collect();
        }
        doc.prebuilt_pages = Some(result.pages).filter(|pages| !pages.is_empty());
        doc.prebuilt_ocr_elements = Some(result.ocr_elements).filter(|elements| !elements.is_empty());
        doc.revisions = Some(result.revisions).filter(|revisions| !revisions.is_empty());
        doc.form_fields = result.form_fields;
        doc.formulas = result.formulas;
        doc.code_intelligence = result.code_intelligence;
        doc.supplied_content = if result.content.is_empty() {
            None
        } else {
            Some(result.content)
        };
        doc
    }
}

impl From<InternalDocument> for crate::types::extraction::ExtractedDocument {
    /// Run the canonical derivation pipeline with `OutputFormat::Plain` and no document
    /// structure derivation. Used at FFI/trait-bridge boundaries where the rich
    /// `InternalDocument` must be converted to the public `ExtractedDocument` shape.
    fn from(doc: InternalDocument) -> Self {
        crate::extraction::derive::derive_extraction_result(doc, false, crate::core::config::OutputFormat::Plain)
    }
}

const SOURCE_PAGE_COUNT_KEY: &str = "xberg:internal:pdf-source-page-count";

impl InternalDocument {
    #[cfg(feature = "pdf")]
    pub(crate) fn set_source_page_count(&mut self, count: u32) {
        self.metadata
            .additional
            .insert(SOURCE_PAGE_COUNT_KEY.into(), count.into());
    }

    pub(crate) fn take_source_page_count(&mut self) -> Option<u32> {
        self.metadata
            .additional
            .remove(SOURCE_PAGE_COUNT_KEY)?
            .as_u64()?
            .try_into()
            .ok()
    }

    /// Opt retained header and footer layers into body rendering, which otherwise skips
    /// furniture layers. Extractor routes that assemble documents from classified paragraphs
    /// keep those layers after their own content-filter pass and need this marker too.
    #[cfg(feature = "pdf")]
    pub(crate) fn mark_retained_furniture_for_render(&mut self, include_headers: bool, include_footers: bool) {
        if !include_headers && !include_footers {
            return;
        }
        for element in &mut self.elements {
            let retained = match element.layer {
                ContentLayer::Header => include_headers,
                ContentLayer::Footer => include_footers,
                _ => false,
            };
            if retained {
                element
                    .attributes
                    .get_or_insert_with(AHashMap::new)
                    .insert(RETAINED_FURNITURE_RENDER_ATTRIBUTE.to_owned(), "true".to_owned());
            }
        }
    }

    /// Apply the content filter to header and footer elements: drop the layers it excludes and opt the
    /// retained ones into body rendering, which otherwise skips furniture layers.
    #[cfg(any(feature = "office", feature = "hwpx", feature = "wordperfect"))]
    pub(crate) fn apply_furniture_filter(&mut self, filter: &crate::core::config::ContentFilterConfig) {
        let mut dropped_tables = Vec::new();
        self.elements.retain_mut(|element| {
            let keep = match element.layer {
                ContentLayer::Header => filter.include_headers,
                ContentLayer::Footer => filter.include_footers,
                _ => return true,
            };
            if !keep && let ElementKind::Table { table_index } = element.kind {
                dropped_tables.push(table_index);
            }
            if keep {
                element
                    .attributes
                    .get_or_insert_with(AHashMap::new)
                    .insert(RETAINED_FURNITURE_RENDER_ATTRIBUTE.to_owned(), "true".to_owned());
            }
            keep
        });
        self.drop_orphaned_tables(&dropped_tables);
    }

    /// Remove the tables whose elements were dropped, renumbering the `Table` elements that remain.
    #[cfg(any(
        feature = "office",
        feature = "hwpx",
        feature = "wordperfect",
        all(feature = "liter-llm", feature = "layout-detection")
    ))]
    pub(crate) fn drop_orphaned_tables(&mut self, dropped: &[u32]) {
        if dropped.is_empty() {
            return;
        }
        let mut index = 0u32;
        self.tables.retain(|_| {
            let keep = !dropped.contains(&index);
            index += 1;
            keep
        });
        for element in &mut self.elements {
            if let ElementKind::Table { table_index } = &mut element.kind {
                *table_index -= dropped.iter().filter(|d| **d < *table_index).count() as u32;
            }
        }
    }

    /// Create a new empty document with the given source format.
    pub fn new(source_format: impl Into<String>) -> Self {
        Self {
            elements: Vec::new(),
            relationships: Vec::new(),
            source_format: source_format.into(),
            metadata: Metadata::default(),
            images: Vec::new(),
            tables: Vec::new(),
            diagrams: Vec::new(),
            uris: Vec::new(),
            uris_dropped: 0,
            children: None,
            mime_type: "application/octet-stream".to_string(),
            processing_warnings: Vec::new(),
            ocr_page_failures: Vec::new(),
            annotations: None,
            prebuilt_pages: None,
            ocr_text_pages: Vec::new(),
            supplied_content: None,
            prebuilt_ocr_elements: None,
            llm_usage: None,
            revisions: None,
            ocr_text_only: false,
            append_ocr_text: false,
            escape_markdown: true,
            include_watermarks: false,
            page_marker_format: None,
            page_numbers: Vec::new(),
            table_anchors: false,
            render_settings: super::render_settings::RenderSettings::default(),
            form_fields: Vec::new(),
            formulas: Vec::new(),
            recorded_formulas: Vec::new(),
            adopted_ocr_document: false,
            withheld_picture_text: None,
            code_intelligence: None,
            pdf_page_coordinate_frames: Vec::new(),
            ocr_page_coordinate_frames: Vec::new(),
            #[cfg(all(any(feature = "ocr", feature = "ocr-pipeline"), feature = "pdf"))]
            ocr_coordinate_frame: None,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_text_claimed_by_tables: false,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_word_lines: Vec::new(),
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_word_lines_filtered: false,
        }
    }

    /// Push an element and return its index.
    pub fn push_element(&mut self, element: InternalElement) -> u32 {
        let idx = self.elements.len() as u32;
        self.elements.push(element);
        idx
    }

    /// Push a relationship.
    pub fn push_relationship(&mut self, relationship: Relationship) {
        self.relationships.push(relationship);
    }

    /// Records `source` on every element that has none.
    #[cfg(feature = "pdf")]
    pub(crate) fn tag_untagged_sources(&mut self, source: ElementSource) {
        for element in &mut self.elements {
            element.source.get_or_insert(source);
        }
    }

    /// Push a table and return its index (for use in `ElementKind::Table`).
    pub fn push_table(&mut self, table: Table) -> u32 {
        let idx = self.tables.len() as u32;
        self.tables.push(table);
        idx
    }

    /// Push an image and return its index (for use in `ElementKind::Image`).
    pub fn push_image(&mut self, image: ExtractedImage) -> u32 {
        let idx = self.images.len() as u32;
        self.images.push(image);
        idx
    }

    /// Maximum number of URIs to collect per document (DoS prevention).
    pub(crate) const MAX_URIS: usize = 100_000;

    /// Push a URI discovered during extraction.
    ///
    /// URIs beyond the `MAX_URIS` cap are dropped to prevent unbounded memory
    /// growth, and counted in [`Self::uris_dropped`] so the derivation step can
    /// tell the caller the list was truncated (#76).
    pub fn push_uri(&mut self, uri: super::uri::ExtractedUri) {
        if self.uris.len() < Self::MAX_URIS {
            self.uris.push(uri);
        } else {
            self.uris_dropped += 1;
        }
    }

    /// Concatenate all element text into a single string, separated by newlines.
    #[cfg(all(test, any(feature = "html", feature = "hwpx")))]
    pub(crate) fn content(&self) -> String {
        self.elements
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// One word of an hOCR line: its text and its box as fractions of the page box of the read, `[left, top,
/// right, bottom]` with the top edge at zero. A word with no box in the hOCR holds zeros. `pub` for the same
/// reason as `OcrPageCoordinateFrame`: a field of `InternalDocument` cannot be `pub(crate)`. ~keep
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWordBox {
    pub text: Box<str>,
    pub bounds: [f32; 4],
}

#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OcrSourceSpan {
    pub(crate) owner: InternalElementId,
    pub(crate) occurrence: usize,
    pub(crate) replacement: Option<(String, String, usize)>,
    pub(crate) insertion: Option<OcrGapInsertion>,
    pub(crate) panel_order: Option<OcrPanelOrder>,
    pub(crate) source: std::ops::Range<usize>,
    pub(crate) destination: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OcrPanelOrder {
    pub(crate) heading: [usize; 2],
    pub(crate) panel: [usize; 5],
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OcrGapInsertion {
    pub(crate) anchors: [[usize; 2]; 2],
    pub(crate) text: String,
}

/// An element of an OCR page without the lines that a table of the page prints.
///
/// The page assembly decides which lines a table prints, and the derivation of the result takes them
/// out. Between the two the element keeps its lines. The swap happens only when the element still
/// reads as `with_lines` and the document still holds every table of `tables`, so a step that
/// changed either one keeps the lines. ~keep
#[derive(Debug, Clone)]
pub(crate) struct WithoutTableLines {
    /// The text of the element when the assembly decided.
    pub(crate) with_lines: String,
    /// The element without the lines, or `None` when no line is left.
    pub(crate) rest: Option<TableLinesRest>,
    /// The cells of each table of the page that the assembly asked.
    pub(crate) tables: Vec<Vec<Vec<String>>>,
}

/// The parts of an element that differ without the lines of a table.
#[derive(Debug, Clone)]
pub(crate) struct TableLinesRest {
    pub(crate) text: String,
    pub(crate) annotations: Vec<TextAnnotation>,
    pub(crate) bbox: Option<BoundingBox>,
    pub(crate) ocr_source_spans: Vec<OcrSourceSpan>,
}

/// Two elements are equal with and without this note: it describes the element and is no part of it.
impl PartialEq for WithoutTableLines {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Which read an element's text, or a table's cells, came from.
#[cfg_attr(alef, alef(skip))]
#[cfg_attr(
    not(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline"))),
    allow(dead_code)
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ElementSource {
    /// The document's own text layer or structure.
    Native,
    /// An OCR read of the page image.
    Ocr,
    /// A vision-language model's read of the page image.
    Vlm,
}

/// A single element in the internal flat document.
///
/// Elements are appended in reading order during extraction. The `depth` field
/// and optional container markers enable tree reconstruction in the derivation step.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InternalElement {
    /// Deterministic identifier.
    pub id: InternalElementId,

    /// What kind of content this element represents.
    pub kind: ElementKind,

    /// Primary text content. Empty for non-text elements (images, page breaks).
    pub text: String,

    /// Nesting depth (0 = root level).
    ///
    /// Extractors set this based on heading level, list indent, blockquote depth, etc.
    /// The tree derivation step uses depth changes to reconstruct parent-child relationships.
    pub depth: u16,

    /// Page number (1-indexed). `None` for non-paginated formats.
    pub page: Option<u32>,

    /// Bounding box in document coordinates.
    pub bbox: Option<BoundingBox>,

    /// Content layer classification (Body, Header, Footer, Footnote).
    pub layer: ContentLayer,

    /// Inline annotations (formatting, links) on this element's text content.
    /// Byte-range based, reuses the existing `TextAnnotation` type.
    pub annotations: Vec<TextAnnotation>,

    /// Format-specific key-value attributes.
    /// Used for CSS classes, LaTeX env names, slide layout names, etc.
    pub attributes: Option<AHashMap<String, String>>,

    /// Optional anchor/key for this element.
    ///
    /// Used by the relationship resolver to match references to targets.
    /// Examples: heading slug `"introduction"`, footnote label `"fn1"`,
    /// citation key `"smith2024"`, figure label `"fig:diagram"`.
    pub anchor: Option<String>,

    /// OCR bounding geometry (rectangle or quadrilateral).
    pub ocr_geometry: Option<OcrBoundingGeometry>,

    #[serde(skip)]
    pub(crate) ocr_source_spans: Vec<OcrSourceSpan>,

    /// What this element is without the lines that a table of its page prints. The lines stay in
    /// `text` until the result is derived, so every step before that reads the page with them. ~keep
    #[serde(skip)]
    pub(crate) without_table_lines: Option<Box<WithoutTableLines>>,
    /// `None` where no step recorded the read, as in every non-PDF format and on PDF elements added
    /// after the reads are reconciled, such as tables, images and formulas.
    #[serde(skip)]
    #[cfg_attr(not(feature = "pdf"), allow(dead_code))]
    pub(crate) source: Option<ElementSource>,

    /// OCR confidence scores (detection + recognition).
    pub ocr_confidence: Option<OcrConfidence>,

    /// OCR rotation metadata.
    pub ocr_rotation: Option<OcrRotation>,
}

impl InternalElement {
    /// Create a simple text element with minimal fields.
    pub fn text(kind: ElementKind, text: impl Into<String>, depth: u16) -> Self {
        let text = text.into();
        let id = InternalElementId::generate(kind.discriminant(), &text, None, 0);
        Self {
            id,
            kind,
            text,
            depth,
            page: None,
            bbox: None,
            layer: ContentLayer::Body,
            annotations: Vec::new(),
            attributes: None,
            anchor: None,
            ocr_geometry: None,
            ocr_source_spans: Vec::new(),
            without_table_lines: None,
            source: None,
            ocr_confidence: None,
            ocr_rotation: None,
        }
    }

    /// Set the page number.
    #[cfg(any(
        feature = "ocr",
        feature = "office",
        feature = "pdf",
        paddle_ocr,
        feature = "xml",
        feature = "hwpx",
        feature = "quality",
        feature = "chunking",
        test
    ))]
    #[allow(dead_code)]
    pub(crate) fn with_page(mut self, page: u32) -> Self {
        self.page = Some(page);
        self
    }

    /// Set the bounding box.
    #[cfg(feature = "office")]
    pub(crate) fn with_bbox(mut self, bbox: BoundingBox) -> Self {
        self.bbox = Some(bbox);
        self
    }

    /// Set the content layer.
    #[cfg(all(
        test,
        any(feature = "ocr", feature = "pdf", paddle_ocr, feature = "xml", feature = "office")
    ))]
    pub(crate) fn with_layer(mut self, layer: ContentLayer) -> Self {
        self.layer = layer;
        self
    }

    /// Set the anchor key.
    #[cfg(test)]
    pub(crate) fn with_anchor(mut self, anchor: impl Into<String>) -> Self {
        self.anchor = Some(anchor.into());
        self
    }

    /// Set attributes.
    #[cfg(feature = "xml")]
    pub(crate) fn with_attributes(mut self, attributes: AHashMap<String, String>) -> Self {
        self.attributes = Some(attributes);
        self
    }

    /// Regenerate the ID with the correct index (call after pushing to the document).
    #[cfg(any(
        feature = "ocr",
        feature = "xml",
        feature = "archives",
        // Native OCR backends enable `ocr-pipeline` without `ocr` or `pdf`; their
        // image unbinarized retry calls `with_index`. `ocr-wasm` on wasm32 has no caller. ~keep
        all(not(target_arch = "wasm32"), feature = "ocr-pipeline"),
        all(feature = "pdf", feature = "ocr-pipeline"),
        feature = "liter-llm",
        feature = "candle-trocr",
        feature = "candle-paddleocr-vl",
        all(
            not(target_arch = "wasm32"),
            any(feature = "candle-glm-ocr", feature = "candle-deepseek-ocr")
        )
    ))]
    pub(crate) fn with_index(mut self, index: u32) -> Self {
        self.id = InternalElementId::generate(self.kind.discriminant(), &self.text, self.page, index);
        self
    }

    /// Mark an image element so whole-page OCR can replace its nested OCR text
    /// without removing the image placeholder or mutating the public image data.
    ///
    /// Only called by the PDF OCR merge planner (`extractors::pdf::ocr`); dead in
    /// builds that enable `ocr`/`ocr-pipeline` without `pdf`. ~keep
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) fn suppress_image_ocr_rendering(&mut self) {
        self.attributes
            .get_or_insert_with(AHashMap::new)
            .insert(SUPPRESS_IMAGE_OCR_RENDER_ATTRIBUTE.to_string(), "true".to_string());
    }

    /// The element of a thematic break.
    pub fn thematic_break() -> Self {
        let mut element = Self::text(ElementKind::Paragraph, "", 0);
        element.set_attribute(THEMATIC_BREAK_ATTRIBUTE, "true");
        element
    }

    /// Whether this element is a [`thematic_break`](Self::thematic_break).
    pub(crate) fn is_thematic_break(&self) -> bool {
        self.kind == ElementKind::Paragraph && self.attribute(THEMATIC_BREAK_ATTRIBUTE).is_some()
    }

    /// Give a list item a task checkbox.
    pub fn set_task_state(&mut self, checked: bool) {
        self.set_attribute(TASK_STATE_ATTRIBUTE, if checked { "checked" } else { "unchecked" });
    }

    /// Whether a list item's task checkbox is checked; `None` without a checkbox.
    pub(crate) fn task_state(&self) -> Option<bool> {
        task_state_from_attributes(self.attributes.as_ref())
    }

    /// Give an image element the title of its picture.
    pub fn set_image_title(&mut self, title: impl Into<String>) {
        let title = title.into();
        if !title.is_empty() {
            self.set_attribute(IMAGE_TITLE_ATTRIBUTE, title);
        }
    }

    /// The title of the picture this image element stands for.
    pub(crate) fn image_title(&self) -> Option<&str> {
        self.attribute(IMAGE_TITLE_ATTRIBUTE)
    }

    /// Keep each `\n` of this paragraph, list item or table as a hard line break.
    pub fn set_hard_line_breaks(&mut self) {
        self.set_attribute(HARD_LINE_BREAKS_ATTRIBUTE, "true");
    }

    fn set_attribute(&mut self, key: &str, value: impl Into<String>) {
        self.attributes
            .get_or_insert_with(AHashMap::new)
            .insert(key.to_string(), value.into());
    }

    fn attribute(&self, key: &str) -> Option<&str> {
        self.attributes.as_ref()?.get(key).map(String::as_str)
    }

    /// Whether renderers should include nested OCR text for this image element.
    pub(crate) fn should_render_image_ocr(&self) -> bool {
        !self
            .attributes
            .as_ref()
            .is_some_and(|attributes| attributes.contains_key(SUPPRESS_IMAGE_OCR_RENDER_ATTRIBUTE))
    }

    /// An anchor for the OCR text of the picture `image_index`, where no placeholder is wanted.
    ///
    /// It is an empty paragraph, so it renders as nothing until the pipeline gives it the
    /// text of the picture, or removes it when the picture gave none. An image element in
    /// its place would render as a placeholder wherever the pipeline did not run. ~keep
    #[cfg(all(any(feature = "pdf", feature = "office"), feature = "ocr", feature = "tokio-runtime"))]
    pub(crate) fn image_ocr_text_anchor(image_index: u32, page: Option<u32>) -> Self {
        let mut anchor = Self::text(ElementKind::Paragraph, "", 0);
        anchor.page = page;
        anchor.attributes = Some(AHashMap::from_iter([(
            IMAGE_OCR_TEXT_ANCHOR_ATTRIBUTE.to_string(),
            image_index.to_string(),
        )]));
        anchor
    }

    /// The picture this element is the OCR text anchor of, if it is one.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    pub(crate) fn image_ocr_text_anchor_index(&self) -> Option<u32> {
        self.attributes
            .as_ref()?
            .get(IMAGE_OCR_TEXT_ANCHOR_ATTRIBUTE)?
            .parse()
            .ok()
    }

    /// The element's text led by its source label, for a renderer that writes a heading as one
    /// plain string.
    pub(crate) fn text_with_source_label(&self) -> std::borrow::Cow<'_, str> {
        match self.list_item_source_label() {
            Some(label) if !label.is_empty() => format!("{label} {}", self.text).into(),
            _ => self.text.as_str().into(),
        }
    }

    /// Attach the literal source marker text (e.g. `"B."`, `"(a)"`, `"iv."`) of a `ListItem`, or
    /// of a numbered `Heading`.
    ///
    /// PDF structure assembly and image layout extraction attach the marker through
    /// `InternalDocumentBuilder::set_list_item_source_label` after removing it from text;
    /// the DOCX extractor attaches the label Word paints from the document's numbering.
    pub(crate) fn set_list_item_source_label(&mut self, label: impl Into<String>) {
        let label = label.into();
        if label.is_empty() {
            return;
        }
        self.attributes
            .get_or_insert_with(AHashMap::new)
            .insert(LIST_ITEM_SOURCE_LABEL_ATTRIBUTE.to_string(), label);
    }

    /// The body of an admonition whose extractor wrote one (see [`ADMONITION_BODY_ATTRIBUTE`]).
    /// `None` for a bodiless admonition, whose text is only its label.
    pub(crate) fn admonition_body(&self) -> Option<&str> {
        let has_body = self.attributes.as_ref()?.contains_key(ADMONITION_BODY_ATTRIBUTE);
        has_body.then_some(self.text.as_str())
    }

    /// How many admonitions hold this element in their body (see [`ADMONITION_DEPTH_ATTRIBUTE`]).
    pub(crate) fn admonition_depth(&self) -> usize {
        self.attributes
            .as_ref()
            .and_then(|attributes| attributes.get(ADMONITION_DEPTH_ATTRIBUTE))
            .and_then(|depth| depth.parse().ok())
            .unwrap_or(0)
    }

    /// The literal source list-marker text, if one was captured (see
    /// [`set_list_item_source_label`](Self::set_list_item_source_label)).
    ///
    /// `None` for list items whose marker text was not confidently recovered -- renderers fall back to
    /// `ElementKind::ListItem::ordered`'s synthesized sequence position in
    /// that case, exactly as they did before this attribute existed.
    pub(crate) fn list_item_source_label(&self) -> Option<&str> {
        self.attributes
            .as_ref()?
            .get(LIST_ITEM_SOURCE_LABEL_ATTRIBUTE)
            .map(String::as_str)
    }

    /// Remove and return the literal source list-marker text, for an item that stops being a
    /// list item.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) fn take_list_item_source_label(&mut self) -> Option<String> {
        self.attributes.as_mut()?.remove(LIST_ITEM_SOURCE_LABEL_ATTRIBUTE)
    }

    /// Attributes safe to expose through the public document structure.
    pub(crate) fn public_attributes(&self) -> Option<std::collections::HashMap<String, String>> {
        let original = self.attributes.as_ref()?;
        let attributes: std::collections::HashMap<String, String> = original
            .iter()
            .filter(|(key, _)| !is_internal_only_attribute(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if attributes.is_empty() && !original.is_empty() {
            None
        } else {
            Some(attributes)
        }
    }

    /// Record the measured dominant font size (in points) for this element.
    ///
    /// Non-finite or non-positive values are ignored rather than stored, since a
    /// bogus measurement is worse than falling back to the default at read time.
    #[cfg(feature = "pdf")]
    pub(crate) fn set_measured_font_size(&mut self, font_size_pt: f32) {
        if !font_size_pt.is_finite() || font_size_pt <= 0.0 {
            return;
        }
        self.attributes
            .get_or_insert_with(AHashMap::new)
            .insert(MEASURED_FONT_SIZE_ATTRIBUTE.to_string(), font_size_pt.to_string());
    }

    /// The measured font size set via [`set_measured_font_size`](Self::set_measured_font_size).
    ///
    /// The attribute map survives a cache round-trip as plain strings, so the stored value is
    /// treated as untrusted and re-validated as finite and positive before being returned.
    #[cfg(feature = "pdf")]
    pub(crate) fn measured_font_size(&self) -> Option<f32> {
        let raw = self.attributes.as_ref()?.get(MEASURED_FONT_SIZE_ATTRIBUTE)?;
        let value: f32 = raw.parse().ok()?;
        (value.is_finite() && value > 0.0).then_some(value)
    }
}

/// Attribute keys that are internal plumbing and must never reach the public
/// `DocumentNode::attributes` surface.
pub(crate) fn is_internal_only_attribute(key: &str) -> bool {
    key == MARKDOWN_PLAIN_TEXT_ATTRIBUTE
        || key == MARKDOWN_ROW_LINES_ATTRIBUTE
        || key == HARD_LINE_BREAKS_ATTRIBUTE
        || key == MARKDOWN_LINE_BREAKS_ATTRIBUTE
        || key == NATIVE_MATH_FORMULA_ATTRIBUTE
        || key == MARKDOWN_IMAGE_REFERENCE_ATTRIBUTE
        || key == RETAINED_FURNITURE_RENDER_ATTRIBUTE
        || key == VERBATIM_HTML_ATTRIBUTE
        || key == SUPPRESS_IMAGE_OCR_RENDER_ATTRIBUTE
        || key == IMAGE_OCR_TEXT_ANCHOR_ATTRIBUTE
        || key == MEASURED_FONT_SIZE_ATTRIBUTE
        || key == NATIVE_TABLE_GRID_ATTRIBUTE
        || key == ADMONITION_BODY_ATTRIBUTE
        || key == ADMONITION_BLOCKS_ATTRIBUTE
        || key == ADMONITION_DEPTH_ATTRIBUTE
        || key == MARKDOWN_INLINE_IMAGES_ATTRIBUTE
        || key == MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE
        || key == KML_FIELD_NAME_ATTRIBUTE
        || key == DOC_NESTED_TABLE_PARENT_ATTRIBUTE
        || key == THEMATIC_BREAK_ATTRIBUTE
        || key == TASK_STATE_ATTRIBUTE
        || key == IMAGE_TITLE_ATTRIBUTE
        || key == PICTURE_PLACEHOLDER_ATTRIBUTE
}

/// [`InternalElement::task_state`], for renderers that hold an element's attributes alone.
pub(crate) fn task_state_from_attributes(attributes: Option<&AHashMap<String, String>>) -> Option<bool> {
    match attributes?.get(TASK_STATE_ATTRIBUTE)?.as_str() {
        "checked" => Some(true),
        "unchecked" => Some(false),
        _ => None,
    }
}

/// [`InternalElement::list_item_source_label`], for renderers that flatten an
/// element into a `(kind, text, .., attributes)` tuple before dispatch
/// (`rendering::comrak_bridge`) rather than keeping `&InternalElement` around.
pub(crate) fn list_item_source_label_from_attributes(attributes: Option<&AHashMap<String, String>>) -> Option<&str> {
    attributes?.get(LIST_ITEM_SOURCE_LABEL_ATTRIBUTE).map(String::as_str)
}

/// `label` of a `GroupStart` that opens a record: one entry of a repeated collection,
/// such as a JSON array item. Namespaced so a source group label (an HTML or djot class)
/// cannot claim it.
pub(crate) const RECORD_GROUP_LABEL: &str = "xberg:record";

/// Whether a `GroupStart` with these attributes opens a record.
pub(crate) fn is_record_group(attributes: Option<&AHashMap<String, String>>) -> bool {
    attributes
        .and_then(|attributes| attributes.get("label"))
        .is_some_and(|label| label == RECORD_GROUP_LABEL)
}

/// Semantic role of an internal element.
///
/// Superset of [`NodeContent`](super::document_structure::NodeContent) variants
/// plus OCR and container markers.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ElementKind {
    /// Document title.
    Title,
    /// Section heading with level (1-6).
    Heading {
        /// Heading depth (1 = h1, 2 = h2, …, 6 = h6).
        level: u8,
    },
    /// Body text paragraph.
    Paragraph,
    /// List item. `ordered` indicates numbered vs bulleted.
    ListItem {
        /// `true` for ordered (numbered) lists; `false` for unordered (bullet) lists.
        ordered: bool,
    },
    /// Code block. Language stored in element attributes.
    Code,
    /// Mathematical formula / equation.
    Formula,
    /// Footnote content (the definition, not the reference marker).
    FootnoteDefinition,
    /// Footnote reference marker in body text.
    FootnoteRef,
    /// Comment content (the definition, not the reference marker). See
    /// [`NodeContent::Comment`](super::document_structure::NodeContent::Comment).
    CommentDefinition,
    /// Comment reference marker in body text.
    CommentRef,
    /// Citation or bibliographic reference.
    Citation,
    /// Presentation slide container.
    Slide {
        /// 1-indexed slide number.
        number: u32,
    },
    /// Definition list term.
    DefinitionTerm,
    /// Definition list description.
    DefinitionDescription,
    /// Admonition / callout (note, warning, tip, etc.). Kind stored in attributes.
    Admonition,
    /// Raw block preserved verbatim. Format stored in attributes.
    RawBlock,
    /// Structured metadata block (frontmatter, email headers).
    MetadataBlock,

    /// Start of a list container.
    ListStart {
        /// `true` for ordered (numbered) lists; `false` for unordered (bullet) lists.
        ordered: bool,
    },
    /// End of a list container.
    ListEnd,
    /// Start of a block quote.
    QuoteStart,
    /// End of a block quote.
    QuoteEnd,
    /// Start of a generic group/section.
    GroupStart,
    /// End of a generic group/section.
    GroupEnd,

    /// Table reference. `table_index` is an index into `InternalDocument::tables`.
    Table {
        /// Index into `InternalDocument::tables` for the referenced table.
        table_index: u32,
    },
    /// Image reference. `image_index` is an index into `InternalDocument::images`.
    Image {
        /// Index into `InternalDocument::images` for the referenced image.
        image_index: u32,
    },
    /// Page break marker.
    PageBreak,

    /// OCR-detected text at a given hierarchical level.
    OcrText {
        /// Hierarchical level (word, line, paragraph, block) of this OCR element.
        level: OcrElementLevel,
    },
}

impl ElementKind {
    /// Get a stable string discriminant for ID generation.
    pub(crate) fn discriminant(&self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Heading { .. } => "heading",
            Self::Paragraph => "paragraph",
            Self::ListItem { .. } => "list_item",
            Self::Code => "code",
            Self::Formula => "formula",
            Self::FootnoteDefinition => "footnote_definition",
            Self::FootnoteRef => "footnote_ref",
            Self::CommentDefinition => "comment_definition",
            Self::CommentRef => "comment_ref",
            Self::Citation => "citation",
            Self::Slide { .. } => "slide",
            Self::DefinitionTerm => "definition_term",
            Self::DefinitionDescription => "definition_description",
            Self::Admonition => "admonition",
            Self::RawBlock => "raw_block",
            Self::MetadataBlock => "metadata_block",
            Self::ListStart { .. } => "list_start",
            Self::ListEnd => "list_end",
            Self::QuoteStart => "quote_start",
            Self::QuoteEnd => "quote_end",
            Self::GroupStart => "group_start",
            Self::GroupEnd => "group_end",
            Self::Table { .. } => "table",
            Self::Image { .. } => "image",
            Self::PageBreak => "page_break",
            Self::OcrText { .. } => "ocr_text",
        }
    }

    /// Returns true if this is a container start marker.
    pub(crate) fn is_container_start(&self) -> bool {
        matches!(self, Self::ListStart { .. } | Self::QuoteStart | Self::GroupStart)
    }

    /// Returns true if this is a container end marker.
    pub(crate) fn is_container_end(&self) -> bool {
        matches!(self, Self::ListEnd | Self::QuoteEnd | Self::GroupEnd)
    }

    /// Returns the matching end marker for a container start, if applicable.
    #[cfg(test)]
    pub(crate) fn matching_end(&self) -> Option<ElementKind> {
        match self {
            Self::ListStart { .. } => Some(Self::ListEnd),
            Self::QuoteStart => Some(Self::QuoteEnd),
            Self::GroupStart => Some(Self::GroupEnd),
            _ => None,
        }
    }
}

/// A relationship between two elements in the document.
///
/// During extraction, targets may be unresolved keys (`RelationshipTarget::Key`).
/// The derivation step resolves these to indices using the element anchor index.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Relationship {
    /// Index of the source element in `InternalDocument::elements`.
    pub source: u32,

    /// Target of the relationship (resolved index or unresolved key).
    pub target: RelationshipTarget,

    /// Semantic kind of the relationship.
    pub kind: RelationshipKind,
}

/// Target of a relationship — either a resolved element index or an unresolved key.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RelationshipTarget {
    /// Resolved: index into `InternalDocument::elements`.
    Index(u32),
    /// Unresolved: key to be matched against element anchors during derivation.
    Key(String),
}

pub use super::document_structure::RelationshipKind;

const _: () = {
    #[allow(dead_code)]
    fn assert_send_sync<T: Send + Sync>() {}
    #[allow(dead_code)]
    fn _check() {
        assert_send_sync::<InternalDocument>();
        assert_send_sync::<InternalElement>();
    }
};

#[cfg(test)]
mod tests;

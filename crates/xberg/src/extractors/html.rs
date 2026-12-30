//! HTML document extractor.

mod encoding;
mod flattened;
mod pictures;
mod tree;

use crate::Result;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::extractors::SyncExtractor;
use crate::plugins::extractor::BuiltinExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityError, SecurityLimits};
use crate::text::utf8_validation;
#[cfg(test)]
use crate::types::Table;
use crate::types::document_structure::TextAnnotation;
use crate::types::extraction::ExtractedImage;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::render_settings::RenderSettings;
use crate::types::uri::{ExtractedUri, classify_uri};
use crate::types::{HtmlMetadata, Metadata, TableGrid};
use async_trait::async_trait;
use bytes::Bytes;
use encoding::{declared_html_encoding, xml_declared_encoding};
use html_to_markdown_rs::InlineImageFormat;
use pictures::read_pictures;
use std::borrow::Cow;
#[cfg(feature = "tokio-runtime")]
use std::path::Path;

#[cfg(feature = "office")]
mod math_markdown;
#[cfg(feature = "office")]
pub(crate) use math_markdown::is_display_math;
#[cfg(feature = "office")]
use math_markdown::{mask_math, tex_is_blank};

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const HTML_WARNING_SOURCE: &str = "html";

#[cfg_attr(alef, alef(skip))]
/// HTML document extractor using html-to-markdown.
pub struct HtmlExtractor;

impl Default for HtmlExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl HtmlExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

/// An HTML `<table>` resolved onto xberg's dense grid, with the source cell
/// roles and merge geometry kept alongside it.
#[derive(Clone)]
struct SourceTable {
    cells: Vec<Vec<String>>,
    /// Positions, spans and `<th>` roles of the source cells.
    grid: TableGrid,
    /// Column labels the source itself declares, i.e. a first row made only of
    /// header cells. `None` when the first row mixes header and data cells or
    /// declares no header at all: a label list the source does not show would
    /// be inferred structure, not preserved structure.
    columns: Option<Vec<String>>,
    /// The formatting of the cells' text.
    annotations: Vec<crate::types::TableCellAnnotation>,
}

impl SourceTable {
    /// `parse` splits a source cell's Markdown into its text and annotations.
    fn from_grid(
        source: &html_to_markdown_rs::types::TableGrid,
        parse: impl Fn(&str) -> (String, Vec<TextAnnotation>),
        budget: &mut SecurityBudget,
    ) -> std::result::Result<Self, SecurityError> {
        let mut texts = Vec::with_capacity(source.cells.len());
        let mut marks = Vec::with_capacity(source.cells.len());
        for cell in &source.cells {
            let (text, annotations) = parse(&cell.content);
            texts.push(text);
            marks.push(annotations);
        }
        let (cells, grid) = crate::extraction::grid_flatten::flatten_positioned_cells_with_roles(
            source.rows as usize,
            source
                .cells
                .iter()
                .zip(texts)
                .map(|(cell, text)| (cell.row, cell.row_span, cell.col_span, cell.is_header, text)),
            budget,
        )?;
        let mut records = Vec::new();
        if grid.cells.len() == marks.len() {
            // The flattening keeps each row's cells in order and the rows in order, so a
            // stable sort by source row lines its cells up with the source cells. ~keep
            let mut order: Vec<usize> = (0..marks.len()).collect();
            order.sort_by_key(|&index| source.cells[index].row);
            for (&index, placed) in order.iter().zip(&grid.cells) {
                records.extend(std::mem::take(&mut marks[index]).into_iter().map(|annotation| {
                    crate::types::TableCellAnnotation {
                        row: placed.row,
                        col: placed.col,
                        annotation,
                    }
                }));
            }
        }
        let columns = first_row_labels(&cells, &grid);
        Ok(Self {
            annotations: crate::rendering::table_math::validated_annotations(&cells, records),
            cells,
            grid,
            columns,
        })
    }

    /// Whether the source declares a header row by marking cells of its first row.
    fn has_header(&self) -> bool {
        self.grid.cells.iter().any(|cell| cell.row == 0 && cell.is_header)
    }

    /// Whether the source grid carries structure the dense cell grid cannot:
    /// a header role or a merge. Without one the cheap text-only path renders
    /// the same table, so no retained grid is attached.
    fn carries_structure(&self) -> bool {
        self.grid
            .cells
            .iter()
            .any(|cell| cell.is_header || cell.row_span > 1 || cell.col_span > 1)
    }

    /// Push the table and, when it carries structure, the retained grid that
    /// lets HTML output emit the source roles and spans.
    fn push(self, b: &mut InternalDocumentBuilder) -> u32 {
        let carries_structure = self.carries_structure();
        let has_header = self.has_header();
        let SourceTable {
            cells,
            grid,
            columns,
            annotations,
        } = self;
        let element = b.push_table_from_cells_with_header(&cells, has_header, columns, None, None);
        b.set_cell_annotations(element, annotations);
        if carries_structure {
            let encoded = serde_json::to_string(&grid).expect("a table grid is always serialisable");
            b.merge_attribute(element, crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE, encoded);
        }
        element
    }
}

/// Column labels the source shows as its first row, or `None` when the row is
/// not entirely header cells.
///
/// A `<th>` row is a declaration the source makes; treating any other first row
/// as column labels would invent a header over data that has none.
fn first_row_labels(cells: &[Vec<String>], grid: &TableGrid) -> Option<Vec<String>> {
    let mut saw_header_cell = false;
    for cell in grid.cells.iter().filter(|cell| cell.row == 0) {
        if !cell.is_header {
            return None;
        }
        saw_header_cell = true;
    }
    saw_header_cell.then(|| cells.first().cloned().unwrap_or_default())
}

// The converter renders heading metadata but keeps semantic text and byte offsets
// in its structured heading. Use that source only when it reproduces the metadata.
fn normalize_redaction_headings(
    metadata: &mut HtmlMetadata,
    structure: &html_to_markdown_rs::types::DocumentStructure,
) {
    use html_to_markdown_rs::types::NodeContent;

    let headings = structure.nodes.iter().filter_map(|node| match &node.content {
        NodeContent::Heading { level, text } => Some((node, *level, text)),
        _ => None,
    });
    if headings.clone().count() != metadata.headers.len() {
        return;
    }

    for (header, (node, level, text)) in metadata.headers.iter_mut().zip(headings) {
        let id = node
            .attributes
            .as_ref()
            .and_then(|attrs| attrs.get("id"))
            .map(String::as_str);
        if header.level == level
            && header.id.as_deref() == id
            && matches_superscript_heading(&header.text, text, &node.annotations)
        {
            header.text.clone_from(text);
        }
    }
}

fn matches_superscript_heading(
    rendered: &str,
    text: &str,
    annotations: &[html_to_markdown_rs::types::TextAnnotation],
) -> bool {
    use html_to_markdown_rs::types::AnnotationKind;

    let [annotation] = annotations else {
        return false;
    };
    let range = annotation.start as usize..annotation.end as usize;
    if !matches!(annotation.kind, AnnotationKind::Superscript)
        || range.is_empty()
        || text.contains(['^', '\\', '\n', '\r'])
    {
        return false;
    }
    let Some((before, payload, after)) = text
        .get(..range.start)
        .zip(text.get(range.clone()))
        .zip(text.get(range.end..))
        .map(|((before, payload), after)| (before, payload, after))
    else {
        return false;
    };
    !payload.chars().any(char::is_whitespace)
        && rendered
            .strip_prefix(before)
            .and_then(|rest| rest.strip_prefix('^'))
            .and_then(|rest| rest.strip_suffix(after))
            .and_then(|rest| rest.strip_suffix('^'))
            == Some(payload)
}

/// Extract URIs from link annotations and push them into the builder.
fn push_link_uris_from_annotations(annotations: &[TextAnnotation], text: &str, b: &mut InternalDocumentBuilder) {
    for ann in annotations {
        if let crate::types::document_structure::AnnotationKind::Link { url, .. } = &ann.kind {
            if url.is_empty() {
                continue;
            }
            let start = ann.start as usize;
            let end = ann.end as usize;
            let label = if ann.start < ann.end && end <= text.len() {
                if text.is_char_boundary(start) && text.is_char_boundary(end) {
                    let slice = &text[start..end];
                    if slice.is_empty() {
                        None
                    } else {
                        Some(slice.to_string())
                    }
                } else {
                    // A non-ASCII document can have an annotation span whose byte
                    // offsets land mid-codepoint; slicing on that would panic.
                    // Degrade gracefully instead: drop the label but keep the URI.
                    b.add_warning(crate::core::diagnostics::warning(
                        HTML_WARNING_SOURCE,
                        format!(
                            "A link annotation ({start}..{end}) did not align with a character \
                             boundary in the source text; its label text was dropped, though the \
                             link URL was preserved"
                        ),
                    ));
                    None
                }
            } else {
                None
            };
            b.push_uri(ExtractedUri {
                url: url.clone(),
                label,
                page: None,
                kind: classify_uri(url),
            });
        }
    }
}

/// Matches a `<math>...</math>` subtree (case-insensitive, spanning newlines) anywhere in
/// raw HTML, mirroring the allowlist already used by `extraction::html::structure` for
/// EPUB/email content.
#[cfg(feature = "office")]
static MATH_TAG_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?is)<math\b[^>]*>.*?</math>").unwrap());

/// Matches a `<script type="math/tex">` block, which MathJax v2 pages use to carry
/// the LaTeX source. `math/tex; mode=display` marks display math.
#[cfg(feature = "office")]
static MATH_SCRIPT_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"(?is)<script[^>]*\btype\s*=\s*["']?math/tex[^"'>]*["']?[^>]*>(.*?)</script>"#).unwrap()
});

/// Matches the `alt` text of an image whose class marks it as a rendered
/// equation, the shape legacy MathJax and MediaWiki pages use.
#[cfg(feature = "office")]
static TEX_IMG_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r#"(?is)<img\b[^>]*\bclass\s*=\s*["'][^"']*\b(?:tex|mwe-math-fallback-image-\w+|latex)\b[^"']*["'][^>]*>"#,
    )
    .unwrap()
});

/// Matches an `alt` attribute's value.
#[cfg(feature = "office")]
static ALT_ATTR_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(?is)\balt\s*=\s*["']([^"']*)["']"#).unwrap());

/// Matches the `<!-- MathML: ... -->` comment that `html-to-markdown-rs` emits inline for
/// every `<math>` element it converts (see `handle_math` in that crate). The comment
/// serializes the raw MathML XML and leaks straight into the Markdown and plain text
/// output; it carries no value once the equation has been recovered as LaTeX below, so it
/// is stripped.
pub(crate) static MATHML_COMMENT_RE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"(?is)<!--\s*MathML:.*?-->\s*").unwrap());

/// Recover MathML equations as LaTeX `Formula` elements (issue #129).
///
/// `html-to-markdown-rs` flattens `<math>` into its token text (`mn`/`mo`/`mi` without
/// operators), so this re-scans the original HTML directly, using the same MathML-to-LaTeX
/// converter the EPUB/email HTML structure builder already calls
/// (`crate::extraction::mathml::convert_mathml_str_to_latex`), and appends one
/// `ElementKind::Formula` element per recovered equation. `converted` is the LaTeX the
/// Markdown pass already produced for the `<math>` elements, in document order. Both convert
/// under `config`'s security limits, so the elements do not depend on the output format.
///
/// Markdown and Djot output already hold what the converted page shows, so the appended
/// elements are marked as written there: they serve the formula list and the other outputs.
fn recover_mathml_formulas(
    html: &str,
    converted: Option<Vec<String>>,
    config: &ExtractionConfig,
    doc: &mut InternalDocument,
) {
    #[cfg(feature = "office")]
    {
        let mut budget = SecurityBudget::from_config(config);
        let in_flow = matches!(config.output_format, OutputFormat::Markdown | OutputFormat::Djot);
        let push_formula = |latex: String, doc: &mut InternalDocument| {
            let trimmed = latex.trim();
            if tex_is_blank(trimmed) {
                return;
            }
            let mut element = crate::types::internal::InternalElement::text(
                crate::types::internal::ElementKind::Formula,
                trimmed.to_string(),
                0,
            );
            if in_flow {
                mark_written_in_flow(&mut element);
            }
            doc.push_element(element);
        };

        // A `math/tex` script and a `mwe-math-fallback-image` are what a page
        // carries *instead of* MathML: MediaWiki emits the image beside the
        // `math` element it falls back from, and MathJax v2 emits the script for
        // pages that ship no MathML at all. Reading them on a page that already
        // has MathML would report every equation twice. A page repeats a short
        // formula legitimately, so the test is which carriers the page uses, not
        // whether two formulas share their text.
        let has_mathml = MATH_TAG_RE.is_match(html);

        match converted {
            Some(formulas) => formulas.into_iter().for_each(|latex| push_formula(latex, doc)),
            None => {
                for m in MATH_TAG_RE.find_iter(html) {
                    let element = crate::extractors::epub::expand_named_entities(m.as_str());
                    if let Ok(latex) = crate::extraction::mathml::convert_mathml_str_to_latex(&element, &mut budget) {
                        push_formula(latex, doc);
                    }
                }
            }
        }

        // A `math/tex` script holds the LaTeX source itself, so it needs no
        // conversion; only its delimiters and entities come off.
        for caps in MATH_SCRIPT_RE.captures_iter(html).filter(|_| !has_mathml) {
            let raw = quick_xml::escape::unescape(caps.get(1).map_or("", |m| m.as_str()))
                .unwrap_or_else(|_| caps.get(1).map_or("", |m| m.as_str()).into());
            let latex = crate::extraction::mathml::strip_style_wrapper(
                crate::extraction::derive::strip_math_delimiters(raw.trim()),
            );
            push_formula(latex.to_string(), doc);
        }

        // A rendered-equation image carries its source in `alt`, which is the
        // only copy of the math on pages that ship no MathML.
        for m in TEX_IMG_RE.find_iter(html).filter(|_| !has_mathml) {
            let Some(alt) = ALT_ATTR_RE.captures(m.as_str()).and_then(|c| c.get(1)) else {
                continue;
            };
            let raw = quick_xml::escape::unescape(alt.as_str()).unwrap_or_else(|_| alt.as_str().into());
            let latex = crate::extraction::mathml::strip_style_wrapper(
                crate::extraction::derive::strip_math_delimiters(raw.trim()),
            );
            push_formula(latex.to_string(), doc);
        }
    }

    // MathML-to-LaTeX conversion needs `roxmltree`, gated behind the `office` feature (see
    // `crate::extraction::mathml`). Without it, equations are dropped rather than mangled.
    #[cfg(not(feature = "office"))]
    let _ = (html, converted, config, doc);
}

/// Keep Markdown and Djot from writing `element` again: their flow already has its content.
fn mark_written_in_flow(element: &mut crate::types::internal::InternalElement) {
    element.attributes.get_or_insert_with(Default::default).insert(
        crate::types::internal::MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE.to_string(),
        "true".to_string(),
    );
}

/// Merge content filter settings into HTML conversion options.
///
/// When `content_filter` is `Some(...)`, adds `"header"` and/or `"footer"` to
/// `strip_tags` so `html-to-markdown-rs` removes those elements during conversion.
/// When `content_filter` is `None`, returns the options unchanged (preserving
/// current default behavior).
pub(crate) fn apply_content_filter_to_html_options(
    options: Option<html_to_markdown_rs::ConversionOptions>,
    content_filter: Option<&crate::core::config::ContentFilterConfig>,
) -> Option<html_to_markdown_rs::ConversionOptions> {
    let Some(filter) = content_filter else {
        return options;
    };

    let mut tags_to_strip: Vec<String> = Vec::new();
    if !filter.include_headers {
        tags_to_strip.push("header".to_string());
    }
    if !filter.include_footers {
        tags_to_strip.push("footer".to_string());
    }

    if tags_to_strip.is_empty() {
        return options;
    }

    let mut opts = options.unwrap_or_default();
    for tag in tags_to_strip {
        if !opts.strip_tags.contains(&tag) {
            opts.strip_tags.push(tag);
        }
    }
    Some(opts)
}

impl Plugin for HtmlExtractor {
    fn name(&self) -> &str {
        "html-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

impl SyncExtractor for HtmlExtractor {
    fn extract_sync(&self, content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        let _span = tracing::debug_span!("extract_html", element_count = tracing::field::Empty,).entered();

        // A page that is not UTF-8 is decoded in the encoding its byte order mark or `<meta>`
        // declares. Without a declaration it goes through the decoder plain text uses: with
        // `quality` that detects the encoding (as browsers do for an undeclared page, which
        // matters for pages saved without the HTTP header that named their charset);
        // without it every undecodable byte becomes U+FFFD. Either way the caller is told
        // when characters were replaced instead of being handed silent mojibake (#171). ~keep
        let (html, decoded_lossily): (Cow<'_, str>, bool) = match utf8_validation::from_utf8(content) {
            Ok(valid) => (Cow::Borrowed(valid), false),
            Err(_) => match declared_html_encoding(content) {
                Some(encoding) => {
                    let (text, _, had_errors) = encoding.decode(content);
                    (text, had_errors)
                }
                None => {
                    if let Some(outcome) = crate::utils::decode_if_mostly_utf8(content) {
                        (Cow::Owned(outcome.text), outcome.replaced_characters)
                    } else {
                        let outcome = crate::utils::decode_with_provenance(content, None);
                        // Where that loses characters, an XML declaration naming an encoding that reads the page
                        // without loss is used instead. A page that is mostly UTF-8 with a stray byte never
                        // reaches this branch, and one the decoder reads cleanly is never changed by it. ~keep
                        let declared = outcome
                            .replaced_characters
                            .then(|| xml_declared_encoding(content))
                            .flatten()
                            .and_then(|encoding| encoding.decode_without_bom_handling_and_without_replacement(content));
                        match declared {
                            Some(text) => (text, false),
                            None => (Cow::Owned(outcome.text), outcome.replaced_characters),
                        }
                    }
                }
            },
        };

        let default_limits = SecurityLimits::default();
        crate::extraction::html::enforce_html_element_cap(
            &html,
            config.security_limits.as_ref().unwrap_or(&default_limits),
        )?;

        let html_options = crate::extraction::html::resolve_conversion_options(
            config.html_options.clone(),
            config.output_format.clone(),
        );
        let html_options = apply_content_filter_to_html_options(Some(html_options), config.content_filter.as_ref())
            .unwrap_or_default();

        let should_extract_images = config.needs_image_data();

        let mut budget = SecurityBudget::from_config(config);

        let inject_placeholders = config
            .images
            .as_ref()
            .map(|img| img.inject_placeholders)
            .unwrap_or(true);

        let (mut doc, mathml_formulas, html_metadata, conversion_warnings, inline_images) = element_tree(
            &html,
            config,
            &html_options,
            inject_placeholders,
            should_extract_images,
            &mut budget,
        )?;

        let meta_title = html_metadata.as_ref().and_then(|m| m.title.clone());
        let meta_authors = html_metadata
            .as_ref()
            .and_then(|m| m.author.as_ref().map(|a| vec![a.clone()]));
        let meta_language = html_metadata.as_ref().and_then(|m| m.language.clone());
        let meta_subject = html_metadata.as_ref().and_then(|m| m.description.clone());
        let meta_keywords = html_metadata.as_ref().and_then(|m| {
            if m.keywords.is_empty() {
                None
            } else {
                Some(m.keywords.clone())
            }
        });

        let format_metadata = html_metadata.map(|m: HtmlMetadata| crate::types::FormatMetadata::Html(Box::new(m)));

        crate::extraction::html::push_conversion_warnings(
            &mut doc.processing_warnings,
            HTML_WARNING_SOURCE,
            "HTML conversion",
            &conversion_warnings,
        );

        if decoded_lossily {
            crate::core::diagnostics::push_lossy_decode_warning(
                &mut doc.processing_warnings,
                HTML_WARNING_SOURCE,
                "HTML source",
            );
        }

        doc.metadata = Metadata {
            title: meta_title,
            authors: meta_authors,
            language: meta_language,
            subject: meta_subject,
            keywords: meta_keywords,
            format: format_metadata,
            ..Default::default()
        };
        doc.mime_type = mime_type.to_string();
        doc.render_settings = RenderSettings::from_conversion_options(&html_options);
        recover_mathml_formulas(&html, mathml_formulas, config, &mut doc);

        // Images extracted here (with binary data and OCR eligibility) each need a matching
        // `ElementKind::Image` element: every renderer resolves images by walking elements, not
        // by reading `doc.images` directly, so a raw `push_image` alone silently drops them.
        // The element tree holds each picture by its address and never its bytes, and correlating
        // the two would require threading image identity through the conversion, so the elements
        // are appended here instead of being placed in-flow. ~keep
        if should_extract_images {
            for (i, img) in inline_images.into_iter().enumerate() {
                let (width, height) = img.dimensions.map_or((None, None), |d| (Some(d.width), Some(d.height)));
                let format: Cow<'static, str> = match img.format {
                    InlineImageFormat::Png => Cow::Borrowed("png"),
                    InlineImageFormat::Jpeg => Cow::Borrowed("jpeg"),
                    InlineImageFormat::Gif => Cow::Borrowed("gif"),
                    InlineImageFormat::Bmp => Cow::Borrowed("bmp"),
                    InlineImageFormat::Webp => Cow::Borrowed("webp"),
                    InlineImageFormat::Svg => Cow::Borrowed("svg"),
                    InlineImageFormat::Other(ref s) => Cow::Owned(s.clone()),
                };

                let extracted = ExtractedImage {
                    data: Bytes::from(img.data),
                    format,
                    image_index: i as u32,
                    page_number: None,
                    width,
                    height,
                    colorspace: None,
                    bits_per_component: None,
                    is_mask: false,
                    description: img.description,
                    ocr_result: None,
                    bounding_box: None,
                    source_path: None,
                    image_kind: None,
                    kind_confidence: None,
                    cluster_id: None,
                    caption: None,
                    qr_codes: Vec::new(),
                };
                let description = extracted.description.clone();
                let image_index = doc.push_image(extracted);
                let text = description.unwrap_or_default();
                let mut element = crate::types::internal::InternalElement::text(
                    crate::types::internal::ElementKind::Image { image_index },
                    text,
                    0,
                );
                if matches!(config.output_format, OutputFormat::Markdown | OutputFormat::Djot) {
                    mark_written_in_flow(&mut element);
                }
                doc.push_element(element);
            }
            crate::extractors::markdown_utils::classify_images(&mut doc.images, config);
        }

        _span.record("element_count", doc.elements.len());

        Ok(doc)
    }
}

type HtmlElementTree = (
    InternalDocument,
    Option<Vec<String>>,
    Option<HtmlMetadata>,
    Vec<html_to_markdown_rs::ProcessingWarning>,
    Vec<html_to_markdown_rs::InlineImage>,
);

/// The elements of `html`, and the LaTeX of its MathML equations when they stand in the text.
fn element_tree(
    html: &str,
    config: &ExtractionConfig,
    options: &html_to_markdown_rs::ConversionOptions,
    inject_placeholders: bool,
    extract_images: bool,
    budget: &mut SecurityBudget,
) -> Result<HtmlElementTree> {
    // Only Markdown output writes MathML as LaTeX; a failed conversion of an equation keeps
    // its flattened text. ~keep
    #[cfg(feature = "office")]
    let (masked, equations) = match mask_math(html, config) {
        Some((masked, equations)) => (Cow::Owned(masked), Some(equations)),
        None => (Cow::Borrowed(html), None),
    };
    #[cfg(not(feature = "office"))]
    let (masked, equations) = (Cow::Borrowed(html), None::<tree::Equations>);

    // The tree preserves emphasis subtrees verbatim for rendering. The converter skips the
    // link and image handlers inside those subtrees, so public metadata follows the caller's
    // options on the original HTML. ~keep
    let (mut metadata, metadata_warnings) = if options.extract_metadata {
        let (_, metadata, warnings) = crate::extraction::html::convert_html_to_text(
            html,
            Some(options.clone()),
            Some(config.output_format.clone()),
        )?;
        (metadata, warnings)
    } else {
        (None, Vec::new())
    };

    let tree_html = tree::prepare_html(&masked);
    let mut tree_options = tree::tree_options(options);
    tree_options.extract_metadata = false;
    let (markdown, _, _, structure, mut conversion_warnings, inline_images) =
        crate::extraction::html::convert_html_structured(
            &tree_html,
            Some(tree_options.clone()),
            Some(OutputFormat::Markdown),
            crate::extraction::html::StructuredParts {
                tables: false,
                images: extract_images,
            },
        )?;
    conversion_warnings.extend(metadata_warnings);
    if cfg!(feature = "redaction")
        && config.redaction.is_some()
        && let (Some(metadata), Some(structure)) = (metadata.as_mut(), structure.as_ref())
    {
        normalize_redaction_headings(metadata, structure);
    }
    // Equations that did not convert leave the conversion's MathML comment behind.
    let markdown = MATHML_COMMENT_RE.replace_all(&markdown, "");

    let sources = match &structure {
        Some(structure) => {
            let mut pictures = read_pictures(structure, &tree_html, Some(tree_options), OutputFormat::Markdown);
            tree::Sources::read(
                structure,
                |index| {
                    pictures.remove(&index).map_or((None, false), |picture| {
                        (picture.link.as_deref().cloned(), picture.in_table)
                    })
                },
                equations.as_ref(),
                options.br_in_tables,
                &options.preserve_tags,
                budget,
            )?
        }
        None => tree::Sources::keeping(&options.preserve_tags),
    };
    let settings = tree::TreeSettings {
        inject_placeholders,
        br_in_tables: options.br_in_tables,
        keep_flattened_tables: matches!(config.output_format, OutputFormat::Markdown | OutputFormat::Djot),
    };
    let mut document = tree::build_tree(&markdown, sources, equations.as_ref(), settings, budget)?;
    // A tree left empty by pictures that take no placeholder has their addresses. ~keep
    let pictures_left_out = !inject_placeholders && !document.uris.is_empty();
    if document.elements.is_empty() && !markdown.trim().is_empty() && !pictures_left_out {
        let mut b = InternalDocumentBuilder::new("html");
        b.push_paragraph(markdown.trim(), vec![], None, None);
        let mut paragraph = b.build();
        paragraph.tables = std::mem::take(&mut document.tables);
        paragraph.uris = std::mem::take(&mut document.uris);
        document = paragraph;
    }
    let formulas = equations.map(|equations| equations.equations.into_iter().map(|(latex, _)| latex).collect());
    Ok((document, formulas, metadata, conversion_warnings, inline_images))
}

fn html_extract_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    HtmlExtractor::new().extract_sync(content, mime_type, config)
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for HtmlExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        #[cfg(feature = "tokio-runtime")]
        if crate::core::batch_mode::is_batch_mode() {
            let content_owned = content.to_vec();
            let mime_owned = mime_type.to_string();
            let config_owned = config.clone();
            let span = tracing::Span::current();
            return tokio::task::spawn_blocking(move || {
                let _guard = span.entered();
                HtmlExtractor::new().extract_sync(&content_owned, &mime_owned, &config_owned)
            })
            .await
            .map_err(crate::core::runtime::join_error)?;
        }
        crate::core::io::extract_bytes_offloaded(content, mime_type, config, html_extract_sync).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        // A batch always parses off the async worker, as `extract_content` does, however small the
        // input; the blocking task takes a handle on the shared buffer instead of a copy.
        #[cfg(feature = "tokio-runtime")]
        if crate::core::batch_mode::is_batch_mode() {
            let mime_owned = mime_type.to_string();
            let config_owned = config.clone();
            let span = tracing::Span::current();
            return tokio::task::spawn_blocking(move || {
                let _guard = span.entered();
                HtmlExtractor::new().extract_sync(&content, &mime_owned, &config_owned)
            })
            .await
            .map_err(crate::core::runtime::join_error)?;
        }
        crate::core::io::extract_shared_offloaded(content, mime_type, config, html_extract_sync).await
    }

    #[cfg(feature = "tokio-runtime")]
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, path, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
        )
    ))]
    async fn extract_path(&self, path: &Path, mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            crate::core::io::extract_path_blocking(path, mime_type, config, html_extract_sync).await
        }
        #[cfg(target_arch = "wasm32")]
        {
            let bytes = crate::core::io::read_file_async(path).await?;
            self.extract_content(&bytes, mime_type, config).await
        }
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["text/html", "application/xhtml+xml"]
    }

    fn priority(&self) -> i32 {
        50
    }

    fn builtin_kind(&self) -> BuiltinExtractor {
        BuiltinExtractor::Html
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityError;

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn batch_mode_extraction_matches_inline_extraction() {
        let html = b"<html><body><h1>Title</h1><p>Body <b>text</b></p></body></html>";
        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let inline = extractor.extract_content(html, "text/html", &config).await.unwrap();
        let batch = crate::core::batch_mode::with_batch_mode(extractor.extract_content(html, "text/html", &config))
            .await
            .unwrap();
        assert!(!inline.elements.is_empty());
        let texts = |doc: &InternalDocument| doc.elements.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert_eq!(texts(&inline), texts(&batch));
    }

    #[cfg(async_native)]
    #[tokio::test]
    async fn extract_path_matches_extract_content() {
        let html = b"<html><body><h1>Title</h1><p>Body <b>text</b></p></body></html>";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.html");
        std::fs::write(&path, html).unwrap();
        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let from_bytes = extractor.extract_content(html, "text/html", &config).await.unwrap();
        let from_path = extractor.extract_path(&path, "text/html", &config).await.unwrap();
        let texts = |doc: &InternalDocument| doc.elements.iter().map(|e| e.text.clone()).collect::<Vec<_>>();
        assert!(!from_bytes.elements.is_empty());
        assert_eq!(texts(&from_bytes), texts(&from_path));
    }

    #[test]
    fn redaction_heading_source_requires_matching_identity_and_exact_markup() {
        let html = "<h2 id='owned'>Jane <sup>Doe</sup></h2>";
        let (_, metadata, _, structure, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        let metadata = metadata.unwrap();
        let structure = structure.unwrap();
        // html-to-markdown-rs 3.22 already reports the heading as plain text. ~keep
        assert_eq!(metadata.headers[0].text, "Jane Doe");

        let mut matching = metadata.clone();
        matching.headers[0].text = "Jane ^Doe^".to_string();
        normalize_redaction_headings(&mut matching, &structure);
        assert_eq!(matching.headers[0].text, "Jane Doe");

        for (level, id, rendered) in [
            (3, "owned", "Jane ^Doe^"),
            (2, "other", "Jane ^Doe^"),
            (2, "owned", "Jane ^Doe^^"),
        ] {
            let mut unproved = metadata.clone();
            let header = &mut unproved.headers[0];
            header.level = level;
            header.id = Some(id.to_string());
            header.text = rendered.to_string();
            normalize_redaction_headings(&mut unproved, &structure);
            assert_eq!(unproved.headers[0].text, rendered);
        }
    }

    /// Helper to extract tables from HTML using the unified converter.
    fn extract_tables(html: &str) -> Vec<Table> {
        let (_, _, table_data, _, _): (String, _, Vec<html_to_markdown_rs::types::TableData>, _, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, None, None).unwrap();
        table_data
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let mut budget = SecurityBudget::from_limits(&SecurityLimits::default());
                let as_written = |cell: &str| (cell.to_string(), Vec::new());
                let source = SourceTable::from_grid(&t.grid, as_written, &mut budget).expect("table fits the budget");
                Table {
                    cells: source.cells.clone(),
                    page_number: (i + 1) as u32,
                    columns: source.columns,
                    bounding_box: None,
                    ..Default::default()
                }
            })
            .collect()
    }

    /// A `<th>` row is the source declaring its column labels; a data row is not,
    /// even though Markdown renders the first row of every table as its header
    /// (GH#2332).
    #[test]
    fn source_header_roles_come_from_the_markup_not_the_row_index() {
        let headed = extract_tables("<table><tr><th>Name</th><th>Score</th></tr><tr><td>A</td><td>1</td></tr></table>");
        assert_eq!(headed[0].columns, Some(vec!["Name".to_string(), "Score".to_string()]));

        let headerless = extract_tables("<table><tr><td>A</td><td>1</td></tr><tr><td>B</td><td>2</td></tr></table>");
        assert_eq!(headerless[0].columns, None);
    }

    #[test]
    fn test_html_extractor_plugin_interface() {
        let extractor = HtmlExtractor::new();
        assert_eq!(extractor.name(), "html-extractor");
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_html_extractor_supported_mime_types() {
        let extractor = HtmlExtractor::new();
        let mime_types = extractor.supported_mime_types();
        assert_eq!(mime_types.len(), 2);
        assert!(mime_types.contains(&"text/html"));
        assert!(mime_types.contains(&"application/xhtml+xml"));
    }

    #[test]
    fn test_extract_html_tables_basic() {
        let html = r#"
            <table>
                <tr><th>Header1</th><th>Header2</th></tr>
                <tr><td>Row1Col1</td><td>Row1Col2</td></tr>
                <tr><td>Row2Col1</td><td>Row2Col2</td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 1);

        let table = &tables[0];
        assert_eq!(table.cells.len(), 3);
        assert_eq!(table.cells[0], vec!["Header1", "Header2"]);
        assert_eq!(table.cells[1], vec!["Row1Col1", "Row1Col2"]);
        assert_eq!(table.cells[2], vec!["Row2Col1", "Row2Col2"]);
        assert_eq!(table.page_number, 1);
        let markdown = crate::table_to_markdown(table);
        assert!(markdown.contains("Header1"));
        assert!(markdown.contains("Row1Col1"));
    }

    /// A non-ASCII document whose link annotation lands mid-codepoint must not panic
    /// `push_link_uris_from_annotations`. `text` is "café" (5 bytes: c, a, f, then the
    /// 2-byte UTF-8 encoding of 'é'); an annotation ending at byte 4 splits that 'é' and
    /// is not a valid `&str` slice boundary. The link's label must be dropped (not sliced)
    /// while the URI itself is still recorded, and a `ProcessingWarning` must name the drop.
    #[test]
    fn should_not_panic_and_should_warn_when_link_annotation_splits_a_codepoint() {
        use crate::types::document_structure::AnnotationKind;

        let text = "caf\u{00e9}";
        assert_eq!(
            text.len(),
            5,
            "'café' must be 5 UTF-8 bytes for this test to be meaningful"
        );
        assert!(!text.is_char_boundary(4), "byte 4 must split the 2-byte 'é' encoding");

        let annotations = vec![TextAnnotation {
            start: 0,
            end: 4,
            kind: AnnotationKind::Link {
                url: "https://example.com".to_string(),
                title: None,
            },
        }];

        let mut builder = InternalDocumentBuilder::new("html");
        push_link_uris_from_annotations(&annotations, text, &mut builder);
        let doc = builder.build();

        assert_eq!(doc.uris.len(), 1, "the URI must still be recorded");
        assert_eq!(doc.uris[0].url, "https://example.com");
        assert_eq!(
            doc.uris[0].label, None,
            "label must be dropped, not sliced mid-codepoint"
        );

        assert_eq!(doc.processing_warnings.len(), 1);
        assert_eq!(doc.processing_warnings[0].source, HTML_WARNING_SOURCE);
        assert!(
            doc.processing_warnings[0].message.contains("character boundary"),
            "warning message was: {}",
            doc.processing_warnings[0].message
        );
    }

    #[test]
    fn test_extract_html_tables_multiple() {
        let html = r#"
            <table>
                <tr><th>Table1</th></tr>
                <tr><td>Data1</td></tr>
            </table>
            <p>Some text</p>
            <table>
                <tr><th>Table2</th></tr>
                <tr><td>Data2</td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 2);
        assert_eq!(tables[0].page_number, 1);
        assert_eq!(tables[1].page_number, 2);
    }

    #[test]
    fn test_extract_html_tables_no_thead() {
        let html = r#"
            <table>
                <tr><td>Cell1</td><td>Cell2</td></tr>
                <tr><td>Cell3</td><td>Cell4</td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 1);

        let table = &tables[0];
        assert_eq!(table.cells.len(), 2);
        assert_eq!(table.cells[0], vec!["Cell1", "Cell2"]);
        assert_eq!(table.cells[1], vec!["Cell3", "Cell4"]);
    }

    #[test]
    fn test_extract_html_tables_empty() {
        let html = "<p>No tables here</p>";
        let tables = extract_tables(html);
        assert_eq!(tables.len(), 0);
    }

    #[test]
    fn test_extract_html_tables_with_nested_elements() {
        let html = r#"
            <table>
                <tr><th>Header <strong>Bold</strong></th></tr>
                <tr><td>Data with <em>emphasis</em></td></tr>
            </table>
        "#;

        let tables = extract_tables(html);
        assert_eq!(tables.len(), 1);

        let table = &tables[0];
        assert!(table.cells[0][0].contains("Header"));
        assert!(table.cells[0][0].contains("Bold"));
        assert!(table.cells[1][0].contains("Data with"));
        assert!(table.cells[1][0].contains("emphasis"));
    }

    #[test]
    fn test_extract_nested_html_tables() {
        let html = r#"
            <table>
                <tr>
                    <th>Category</th>
                    <th>Details &amp; Nested Data</th>
                </tr>
                <tr>
                    <td><strong>Project Alpha</strong></td>
                    <td>
                    <table>
                        <tr><th>Task ID</th><th>Status</th><th>Priority</th></tr>
                        <tr><td>001</td><td>Completed</td><td>High</td></tr>
                        <tr><td>002</td><td>In Progress</td><td>Medium</td></tr>
                    </table>
                    </td>
                </tr>
                <tr>
                    <td><strong>Project Beta</strong></td>
                    <td>No sub-tasks assigned yet.</td>
                </tr>
            </table>
        "#;

        let tables = extract_tables(html);

        assert!(
            tables.len() >= 2,
            "Expected at least 2 tables (outer + nested), found {}",
            tables.len()
        );

        let nested = tables
            .iter()
            .find(|t| {
                t.cells
                    .first()
                    .is_some_and(|row| row.iter().any(|c| c.contains("Task ID")))
            })
            .expect("Should find nested table with Task ID header");

        assert_eq!(nested.cells[0].len(), 3, "Nested table header should have 3 columns");
        assert!(nested.cells[0][0].contains("Task ID"));
        assert!(nested.cells[0][1].contains("Status"));
        assert!(nested.cells[0][2].contains("Priority"));
        assert_eq!(
            nested.cells.len(),
            3,
            "Nested table should have 3 rows (header + 2 data)"
        );
        assert!(nested.cells[1][0].contains("001"));
        assert!(nested.cells[1][1].contains("Completed"));
        assert!(nested.cells[2][0].contains("002"));
        assert!(nested.cells[2][1].contains("In Progress"));
    }

    #[tokio::test]
    async fn test_html_extractor_with_table() {
        let html = r#"
            <html>
                <body>
                    <h1>Test Page</h1>
                    <table>
                        <tr><th>Name</th><th>Age</th></tr>
                        <tr><td>Alice</td><td>30</td></tr>
                        <tr><td>Bob</td><td>25</td></tr>
                    </table>
                </body>
            </html>
        "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(!result.tables.is_empty(), "Should have at least one table");
        let table = &result.tables[0];
        assert_eq!(table.cells.len(), 3);
        assert_eq!(table.cells[0], vec!["Name", "Age"]);
        assert_eq!(table.cells[1], vec!["Alice", "30"]);
        assert_eq!(table.cells[2], vec!["Bob", "25"]);
    }

    #[tokio::test]
    async fn should_carry_the_same_text_in_the_content_and_the_elements() {
        let html = "<html><body><h1>Title</h1><p>First <em>bold</em> paragraph.</p>\
            <p>See <a href=\"https://example.com/a\">the docs</a></p><ul><li>One item</li></ul>\
            <table><tr><th>Name</th></tr><tr><td>Alice</td></tr></table></body></html>";
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };

        let document = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction should succeed");

        let content = crate::rendering::render_markdown(&document);
        let words = |text: &str| -> Vec<String> {
            text.split(|c: char| !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_string)
                .collect()
        };
        // A table element holds its cells in `tables`, and a link's target is markup, not text.
        let element_words: Vec<String> = document
            .elements
            .iter()
            .flat_map(|element| match element.kind {
                crate::types::internal::ElementKind::Table { table_index } => document.tables[table_index as usize]
                    .cells
                    .iter()
                    .flatten()
                    .flat_map(|cell| words(cell))
                    .collect(),
                _ => words(&element.text),
            })
            .collect();
        assert_eq!(words(&content.replace("(https://example.com/a)", "")), element_words);
        assert_eq!(
            element_words,
            [
                "Title",
                "First",
                "bold",
                "paragraph",
                "See",
                "the",
                "docs",
                "One",
                "item",
                "Name",
                "Alice"
            ]
        );
    }

    #[tokio::test]
    async fn should_report_a_header_row_only_for_tables_that_mark_one() {
        let html = r#"<table><tr><th>Name</th></tr><tr><td>Alice</td></tr></table>
            <table><tr><td>Bob</td></tr><tr><td>Carol</td></tr></table>"#;

        let document = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction should succeed");

        let headers: Vec<bool> = document.tables.iter().map(|table| table.has_header).collect();
        assert_eq!(headers, [true, false]);
    }

    #[tokio::test]
    async fn should_fail_when_table_spans_imply_more_cells_than_the_limit() {
        let html = r#"<table><tr><td colspan="1000">wide</td></tr><tr><td>a</td></tr></table>"#;
        let config = ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_table_cells: 100,
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect_err("2000 cells exceed a limit of 100");

        assert!(error.to_string().contains("max_table_cells"), "{error}");
    }

    /// Regression test: `extract_sync` used to additionally re-push every table via the raw,
    /// element-less `InternalDocument::push_table`, on top of the correctly-created table
    /// element of the element tree. That created a duplicate, unreferenced entry in
    /// `doc.tables` for every table (and double-counted cells against the security budget)
    /// without changing rendered output. Assert there is exactly one table, not two.
    #[tokio::test]
    async fn test_html_extractor_table_is_not_duplicated_in_structured_output() {
        let html = r#"
            <html>
                <body>
                    <table>
                        <tr><th>Name</th><th>Age</th></tr>
                        <tr><td>Alice</td><td>30</td></tr>
                    </table>
                </body>
            </html>
        "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(
            result.tables.len(),
            1,
            "table should not be duplicated: {:?}",
            result.tables
        );
    }

    /// REV-C6 regression for GH#1662: an OCR-only config must read a real inline image's
    /// bytes, the same container-level fix `docx.rs`, `ppt.rs` and `pptx.rs` share through
    /// `needs_image_data`. HTML carried the identical latent defect: before the fix an
    /// OCR-only config (no `extract_images`) skipped reading the inline image at all.
    #[tokio::test]
    async fn test_html_ocr_only_config_reads_real_inline_image_bytes() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(r#"<html><body><img src="data:image/png;base64,{png_b64}" alt="a photo"></body></html>"#);

        let config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };

        let extractor = HtmlExtractor::new();
        let doc = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("inline image extraction must succeed");

        assert_eq!(doc.images.len(), 1, "the single inline image must be read");
        assert!(
            !doc.images[0].data.is_empty(),
            "an OCR-only config must read the real inline image bytes, not skip them"
        );
    }

    /// Regression test: extracted inline image bytes must be reachable from a matching
    /// `ElementKind::Image` element, otherwise renderers silently drop the image (and any OCR
    /// content attached to it) since they look images up by walking elements, not `doc.images`
    /// directly.
    #[tokio::test]
    async fn test_html_extractor_inline_image_produces_image_element() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(r#"<html><body><img src="data:image/png;base64,{png_b64}" alt="a photo"></body></html>"#);

        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let extractor = HtmlExtractor::new();
        let doc = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction should succeed");

        assert_eq!(doc.images.len(), 1, "expected one extracted image in {:?}", doc.images);
        let image_element_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Image { .. }))
            .count();
        assert_eq!(
            image_element_count, 1,
            "expected one Image element in {:?}",
            doc.elements
        );
    }

    #[tokio::test]
    async fn should_not_cache_markdown_before_inline_image_ocr_runs() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(r#"<html><body><p>Stock list</p><img src="data:image/png;base64,{png_b64}"></body></html>"#);
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };

        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed");

        assert!(doc.supplied_content.is_none());
        assert_eq!(doc.images.len(), 1);
    }

    const SCRIPT_TABLE: &str = "<table><tr><th>Value</th></tr><tr><td>10<sup>9</sup> H<sub>2</sub>O</td></tr></table>";
    const LITERAL_TAG_TABLE: &str =
        "<table><tr><td>H<sub>2</sub>O</td></tr><tr><td>&lt;sub&gt;x&lt;/sub&gt;</td></tr></table>";

    #[tokio::test]
    async fn should_keep_html_cell_scripts_when_markdown_is_rendered_from_elements_gh3505() {
        let png_b64 =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==";
        let html = format!(
            r#"<html><body>{SCRIPT_TABLE}<p>Between</p>{LITERAL_TAG_TABLE}<img src="data:image/png;base64,{png_b64}"></body></html>"#
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed");
        assert!(
            doc.supplied_content.is_none(),
            "embedded-image OCR renders from elements"
        );
        assert_eq!(doc.tables[0].cells[1], ["109 H2O"]);
        let table_markdown = crate::rendering::render_markdown(&doc);
        assert!(
            table_markdown.contains("| 10<sup>9</sup> H<sub>2</sub>O |"),
            "{table_markdown}"
        );
        // A cell whose source spells a tag as text keeps its text as converted; the others split. ~keep
        assert_eq!(doc.tables[1].cells, [vec!["H2O"], vec!["<sub>x</sub>"]]);
        let markdown = crate::rendering::render_markdown(&doc);
        let rows: Vec<_> = markdown.lines().filter(|line| line.starts_with('|')).collect();
        // The second table marks no header cell, so its header row is empty.
        assert_eq!(
            rows,
            [
                "| Value                         |",
                "| ----------------------------- |",
                "| 10<sup>9</sup> H<sub>2</sub>O |",
                "|                  |",
                "| ---------------- |",
                "| H<sub>2</sub>O   |",
                "| \\<sub\\>x\\</sub\\> |",
            ],
            "{markdown}"
        );
    }

    async fn markdown_document(html: &str) -> InternalDocument {
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("HTML extraction must succeed")
    }

    fn has_cell_scripts(doc: &InternalDocument) -> bool {
        doc.tables.iter().any(|table| !table.cell_annotations.is_empty())
    }

    #[tokio::test]
    async fn should_keep_the_formatting_of_a_scripted_html_table_cell_gh3505() {
        let doc = markdown_document(
            r#"<table><tr><td><code>k</code></td><td><del>old</del></td><td><a href="https://x.io">https://x.io</a></td><td>H<sub>2</sub>O</td></tr></table>"#,
        )
        .await;
        assert_eq!(doc.tables[0].cells[0], ["k", "old", "https://x.io", "H2O"]);
        assert!(has_cell_scripts(&doc));
        let rendered = crate::rendering::render_markdown(&doc);
        assert_eq!(
            rendered.lines().collect::<Vec<_>>(),
            [
                "|     |         |                |                |",
                "| --- | ------- | -------------- | -------------- |",
                "| `k` | ~~old~~ | <https://x.io> | H<sub>2</sub>O |",
            ],
            "{rendered}"
        );
    }

    #[tokio::test]
    async fn should_keep_a_script_tag_spelled_in_an_abbr_title_as_text_gh3505() {
        let doc = markdown_document(
            r#"<table><tr><td><abbr title="&lt;sub&gt;x&lt;/sub&gt;">H2O</abbr></td><td>10<sup>9</sup></td></tr></table>"#,
        )
        .await;
        assert!(has_cell_scripts(&doc), "{:?}", doc.tables[0].cells);
        assert!(
            doc.tables[0].cells[0][0].contains("<sub>x</sub>"),
            "{:?}",
            doc.tables[0].cells
        );
        assert_eq!(doc.tables[0].cells[0][1], "109");
    }

    #[tokio::test]
    async fn should_keep_a_script_tag_spelled_in_an_img_alt_as_text_gh3505() {
        let doc = markdown_document(
            r#"<table><tr><td><img src="a.png" alt="&lt;sub&gt;x&lt;/sub&gt;"> H<sub>2</sub>O</td></tr></table>"#,
        )
        .await;
        assert_eq!(doc.tables[0].cells[0][0], "![<sub>x</sub>](a.png) H2O");
        let scripts: Vec<_> = doc.tables[0]
            .cell_annotations
            .iter()
            .map(|record| &record.annotation)
            .filter(|annotation| crate::types::internal::annotated_picture(&annotation.kind).is_none())
            .collect();
        assert_eq!(scripts, [&crate::types::builder::subscript(24, 25)]);
    }

    fn table_cells(doc: &InternalDocument) -> Vec<Vec<Vec<String>>> {
        doc.tables.iter().map(|table| table.cells.clone()).collect()
    }

    #[tokio::test]
    async fn should_keep_a_script_tag_spelled_in_an_attribute_beside_a_caption_script_as_text_gh3505() {
        let doc = markdown_document(
            r#"<table><caption>H<sub>2</sub>O</caption><tr><td><abbr title="&lt;sup&gt;x&lt;/sup&gt;">y</abbr></td></tr></table>"#,
        )
        .await;
        assert!(!has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert!(
            doc.tables[0].cells[0][0].contains("<sup>x</sup>"),
            "{:?}",
            table_cells(&doc)
        );
    }

    #[tokio::test]
    async fn should_not_count_a_keyboard_script_as_a_cell_script_gh3505() {
        let doc = markdown_document(r#"<table><tr><td><kbd><sub>x</sub></kbd> H<sub>2</sub>O</td></tr></table>"#).await;
        assert_eq!(table_cells(&doc), [[["x H2O"]]]);
        let annotations: Vec<_> = doc.tables[0]
            .cell_annotations
            .iter()
            .map(|record| record.annotation.clone())
            .collect();
        assert_eq!(
            annotations,
            [
                TextAnnotation {
                    start: 0,
                    end: 1,
                    kind: crate::types::document_structure::AnnotationKind::Code,
                },
                crate::types::builder::subscript(3, 4),
            ]
        );
    }

    #[tokio::test]
    async fn should_not_count_a_script_holding_only_a_no_break_space_gh3505() {
        let doc = markdown_document(r#"<table><tr><td>a<sub>&nbsp;</sub>b H<sub>2</sub>O</td></tr></table>"#).await;
        assert_eq!(table_cells(&doc), [[["a b H2O"]]]);
        assert!(has_cell_scripts(&doc));
    }

    #[tokio::test]
    async fn should_split_the_scripts_of_a_table_after_a_nested_and_an_empty_table_gh3505_coverage() {
        let doc = markdown_document(
            r#"<table><tr><td>a<table><tr><td>H<sub>2</sub>O</td></tr></table></td></tr></table><table></table><table><tr><td>10<sup>9</sup></td></tr></table>"#,
        )
        .await;
        let last = doc
            .tables
            .iter()
            .find(|table| table.cells == [["109"]])
            .expect("the last table keeps its own cell");
        let annotations: Vec<_> = last.cell_annotations.iter().map(|record| &record.annotation).collect();
        assert_eq!(annotations, [&crate::types::builder::superscript(2, 3)]);
    }

    #[tokio::test]
    async fn should_split_real_scripts_beside_a_cell_spelling_a_script_tag_gh3546() {
        let doc = markdown_document(
            r#"<table><tr><td rowspan="2">&lt;sup&gt;n&lt;/sup&gt;</td><td>10<sup>9</sup></td></tr><tr><td><abbr title="&lt;sub&gt;x&lt;/sub&gt;">y</abbr></td></tr><tr><td>H<sub>2</sub>O</td><td>z</td></tr></table>"#,
        )
        .await;
        assert!(has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert_eq!(doc.tables[0].cells[0], ["<sup>n</sup>", "109"]);
        assert_eq!(doc.tables[0].cells[2], ["H2O", "z"]);
        let markdown = crate::rendering::render_markdown(&doc);
        let rows: Vec<String> = markdown
            .lines()
            .filter(|line| line.starts_with('|'))
            .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        assert_eq!(rows[2], "| \\<sup\\>n\\</sup\\> | 10<sup>9</sup> |", "{markdown}");
        assert_eq!(rows[4], "| H<sub>2</sub>O | z |", "{markdown}");
    }

    #[tokio::test]
    async fn should_pair_source_cells_in_row_group_order_when_tfoot_comes_first_gh3546() {
        let doc = markdown_document(
            r#"<table><tfoot><tr><td><abbr title="&lt;sub&gt;x&lt;/sub&gt;">y</abbr></td></tr></tfoot><tbody><tr><td>H<sub>2</sub>O</td></tr></tbody></table>"#,
        )
        .await;
        let cells = table_cells(&doc);
        assert_eq!(cells[0][0], ["H2O"], "{cells:?}");
        assert!(cells[0][1][0].contains("<sub>x</sub>"), "{cells:?}");
        assert!(has_cell_scripts(&doc), "{cells:?}");
    }

    #[tokio::test]
    async fn should_not_count_a_script_holding_only_a_named_space_reference_gh3546() {
        let doc = markdown_document(
            r#"<table><tr><td>a<sub>&ensp;</sub>b<sup>&ThinSpace;</sup>c<sub>&emsp13;</sub>d H<sub>2</sub>O</td></tr></table>"#,
        )
        .await;
        assert!(has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert!(doc.tables[0].cells[0][0].ends_with("d H2O"), "{:?}", table_cells(&doc));
    }

    #[tokio::test]
    async fn should_keep_header_cells_when_the_conversion_drops_an_earlier_table_gh3861() {
        let doc = markdown_document(
            "<nav><table><tr><th>Menu</th></tr><tr><td>Home</td></tr></table></nav>\
             <table><tr><th>Name</th><th>Score</th></tr><tr><td>A</td><td>1</td></tr></table>",
        )
        .await;
        let columns: Vec<_> = doc.tables.iter().map(|table| table.columns.clone()).collect();
        assert_eq!(
            columns,
            [Some(vec!["Name".to_string(), "Score".to_string()])],
            "{:?}",
            table_cells(&doc)
        );
    }

    #[tokio::test]
    async fn should_not_read_a_tag_named_like_a_script_as_a_script_tag_gh3546() {
        let doc = markdown_document(r#"<table><tr><td>&lt;subject&gt; H<sub>2</sub>O</td></tr></table>"#).await;
        assert!(has_cell_scripts(&doc), "{:?}", table_cells(&doc));
        assert!(doc.tables[0].cells[0][0].ends_with(" H2O"), "{:?}", table_cells(&doc));
    }

    #[tokio::test]
    async fn should_write_html_table_scripts_in_markdown_gh3505() {
        let doc = markdown_document(SCRIPT_TABLE).await;
        let markdown = crate::rendering::render_markdown(&doc);
        let row = markdown.lines().find(|line| line.contains("10<sup>9</sup>"));
        assert_eq!(row, Some("| 10<sup>9</sup> H<sub>2</sub>O |"), "{markdown}");
    }

    #[tokio::test]
    async fn test_html_extractor_with_djot_output() {
        let html = r#"
        <html>
            <body>
                <h1>Test Page</h1>
                <p>Content with <strong>emphasis</strong>.</p>
            </body>
        </html>
    "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig {
            output_format: OutputFormat::Djot,
            ..Default::default()
        };

        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.mime_type, "text/html");
        assert!(
            result.content.contains("Test Page"),
            "Should contain heading text: {}",
            result.content
        );
        assert!(
            result.content.contains("emphasis"),
            "Should contain emphasis text: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn test_html_extractor_djot_double_conversion_prevention() {
        let html = r#"
        <html>
            <body>
                <h1>Test</h1>
                <p>Content with <strong>bold</strong> text.</p>
            </body>
        </html>
    "#;

        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig {
            output_format: OutputFormat::Djot,
            ..Default::default()
        };

        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.mime_type, "text/html");
        let original_content = result.content.clone();

        let pipeline_result = crate::core::pipeline::apply_output_format(result.clone(), OutputFormat::Djot);

        assert_eq!(pipeline_result.content, original_content);
        assert_eq!(pipeline_result.mime_type, "text/html");
    }

    fn elements_of(html: &str, inject_placeholders: bool) -> InternalDocument {
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                inject_placeholders,
                ..Default::default()
            }),
            ..Default::default()
        };
        HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &config)
            .expect("HTML extraction must succeed")
    }

    #[test]
    fn test_element_tree_basic() {
        let doc = elements_of("<h1>Title</h1><p>Hello world.</p>", true);
        let text: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(text, ["", "Title", "Hello world.", ""]);
    }

    #[test]
    fn should_keep_rules_task_items_and_code_languages_in_the_element_tree() {
        for (html, markdown) in [
            ("<p>a</p><hr><p>b</p>", "a\n\n-----\n\nb\n"),
            (
                r#"<ul><li><input type="checkbox" checked> done</li><li><input type="checkbox"> todo</li></ul>"#,
                "- [x] done\n- [ ] todo\n",
            ),
            (
                r#"<pre><code class="language-rust">let a = 1;</code></pre>"#,
                "```rust\nlet a = 1;\n```\n",
            ),
        ] {
            let doc = elements_of(html, true);
            assert_eq!(crate::rendering::render_markdown(&doc), markdown, "{html}");
        }
    }

    #[test]
    fn should_read_a_definition_list_as_terms_and_descriptions() {
        use crate::types::internal::ElementKind;

        let doc = elements_of("<dl><dt>Term</dt><dd>Meaning</dd></dl>", true);
        let definitions: Vec<_> = doc
            .elements
            .iter()
            .filter(|element| {
                matches!(
                    element.kind,
                    ElementKind::DefinitionTerm | ElementKind::DefinitionDescription
                )
            })
            .map(|element| (element.kind, element.text.as_str()))
            .collect();
        assert_eq!(
            definitions,
            [
                (ElementKind::DefinitionTerm, "Term"),
                (ElementKind::DefinitionDescription, "Meaning"),
            ]
        );
    }

    #[test]
    fn should_not_pass_an_empty_definition_mark_to_the_next_paragraph() {
        use crate::types::internal::ElementKind;

        let doc = elements_of("<dl><dt>Term</dt><dd></dd></dl><p>Body</p>", true);
        let body: Vec<_> = doc
            .elements
            .iter()
            .filter(|element| element.text == "Body")
            .map(|element| element.kind)
            .collect();
        assert_eq!(body, [ElementKind::Paragraph]);
    }

    #[test]
    fn should_keep_the_list_a_description_opens_with() {
        use crate::types::internal::ElementKind;

        let doc = elements_of("<dl><dt>Term</dt><dd><ul><li>a</li></ul></dd></dl>", true);
        let items: Vec<&str> = doc
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::ListItem { .. }))
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(items, ["a"]);
        assert!(
            doc.elements
                .iter()
                .all(|element| element.kind != ElementKind::DefinitionDescription)
        );
    }

    #[tokio::test]
    async fn test_extract_sync_plain_text_has_content() {
        let html = r#"<h1>Title</h1><p>Hello world</p>"#;
        let extractor = HtmlExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .unwrap();
        assert!(
            !result.elements.is_empty(),
            "InternalDocument should have elements, got: {:?}",
            result.elements.len()
        );
        let content = result.content();
        assert!(
            content.contains("Title"),
            "Content should contain heading: '{}'",
            content
        );
    }

    #[test]
    fn test_no_css_or_script_leaking() {
        let html = r#"
        <html>
            <head>
                <style>body { color: red; } .hidden { display: none; }</style>
                <script>alert('xss');</script>
                <script type="application/ld+json">{"@type": "Article"}</script>
            </head>
            <body>
                <h1>Clean Content</h1>
                <p>This should be the only content.</p>
            </body>
        </html>
        "#;

        let doc = elements_of(html, true);

        for elem in &doc.elements {
            let text = elem.text.as_str();
            assert!(
                !text.contains("color: red"),
                "CSS should not leak into elements: {:?}",
                text
            );
            assert!(
                !text.contains("alert("),
                "Script should not leak into elements: {:?}",
                text
            );
            assert!(
                !text.contains("@type"),
                "JSON-LD should not leak into elements: {:?}",
                text
            );
        }
    }

    #[test]
    fn test_html_inject_placeholders_true() {
        let html = r#"<html><body><img src="test.png" alt="test image"></body></html>"#;
        let doc = elements_of(html, true);
        let content = doc.content();
        assert!(
            content.contains("!["),
            "inject_placeholders=true should produce image markdown placeholder, got: '{}'",
            content
        );
    }

    #[test]
    fn test_html_inject_placeholders_false() {
        let html = r#"<html><body><img src="test.png" alt="test image"></body></html>"#;
        let doc = elements_of(html, false);
        let content = doc.content();
        assert!(
            !content.contains("!["),
            "inject_placeholders=false should not produce image markdown placeholder, got: '{}'",
            content
        );
        assert!(
            !doc.uris.is_empty(),
            "Image URI should still be collected when inject_placeholders=false"
        );
        assert!(
            doc.uris.iter().any(|u| u.url.contains("test.png")),
            "Should have URI for test.png"
        );
    }

    #[test]
    fn should_keep_html_metadata_as_front_matter_in_markdown_output_gh2295() {
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let html = b"<html><head><title>T</title><meta name=\"description\" content=\"d\"></head>\
                     <body><p>x</p></body></html>";
        let document = HtmlExtractor.extract_sync(html, "text/html", &config).unwrap();
        assert_eq!(
            crate::rendering::render_markdown(&document),
            "---\nmeta-description: d\ntitle: T\n---\n\nx\n"
        );
    }

    /// Test that extract_metadata=false is respected (issue #1171).
    /// When the user explicitly sets extract_metadata to false, no metadata
    /// should be returned, even if the HTML contains meta tags.
    #[test]
    fn test_extract_metadata_false_is_respected() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>This Is A Title</title>
    <meta name="description" content="This is the description">
    <meta name="author" content="John Doe">
  </head>
  <body>
    <h1>Content Heading</h1>
    <p>Some content here.</p>
  </body>
</html>"#;

        let options = html_to_markdown_rs::ConversionOptions {
            extract_metadata: false,
            ..Default::default()
        };

        let (content, metadata, _, _, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, Some(options), None).unwrap();

        assert!(content.contains("Content Heading"));

        assert!(
            metadata.is_none() || metadata.as_ref().unwrap().is_empty(),
            "Metadata should be None or empty when extract_metadata=false, but got: {:?}",
            metadata
        );
    }

    /// Test that extract_metadata=true returns metadata (default behavior).
    #[test]
    fn test_extract_metadata_true_returns_metadata() {
        let html = r#"<!DOCTYPE html>
<html>
  <head>
    <title>This Is A Title</title>
    <meta name="description" content="This is the description">
    <meta name="author" content="Jane Doe">
  </head>
  <body>
    <h1>Content Heading</h1>
    <p>Some content here.</p>
  </body>
</html>"#;

        let options = html_to_markdown_rs::ConversionOptions {
            extract_metadata: true,
            ..Default::default()
        };

        let (content, metadata, _, _, _) =
            crate::extraction::html::convert_html_to_markdown_with_tables(html, Some(options), None).unwrap();

        assert!(content.contains("Content Heading"));

        assert!(metadata.is_some(), "Metadata should be Some when extract_metadata=true");
        let meta = metadata.unwrap();
        assert_eq!(
            meta.title,
            Some("This Is A Title".to_string()),
            "Title should be extracted"
        );
        assert_eq!(
            meta.description,
            Some("This is the description".to_string()),
            "Description should be extracted"
        );
        assert_eq!(meta.author, Some("Jane Doe".to_string()), "Author should be extracted");
    }

    // Formula recovery is compiled only under `office`: `recover_mathml_formulas`
    // gates its whole body on that feature because the MathML->LaTeX converter needs
    // roxmltree. Without it no `Formula` element is ever produced, so the assertions
    // below are unsatisfiable rather than wrong.
    /// MathJax v2 pages carry the LaTeX source in a `math/tex` script, which is
    /// the only copy of the math on a page that ships no MathML.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_math_tex_script_becomes_a_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Einstein wrote
            <script type="math/tex; mode=display">E = mc^2</script></p></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["E = mc^2"]);
    }

    /// MathML reaches Markdown output as delimited LaTeX.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_reaches_markdown_as_latex() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Set <math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow><mo>{</mo><mi>x</mi></mrow><annotation encoding="application/x-tex">\{x</annotation></semantics></math> here.</p>
<math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mtable><mtr><mtd><mn>1</mn></mtd><mtd><mn>2</mn></mtd></mtr><mtr><mtd><mn>3</mn></mtd><mtd><mn>4</mn></mtd></mtr></mtable></math><math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mi>y</mi></math></body></html>"#;
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = crate::rendering::render_markdown(&doc);
        assert!(markdown.contains(r"Set $\\{x$ here."), "got: {markdown}");
        assert!(
            markdown.contains(r"$$\begin{matrix}1 & 2 \\\ 3 & 4\end{matrix}$$ $$y$$"),
            "got: {markdown}"
        );
    }

    /// Display math stays inline, and list items, table columns and a literal `$` survive the
    /// equations.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_latex_keeps_its_markdown_context() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body>
<p>Let <math display="block"><mi>x</mi></math> where x.</p>
<p><span><math display="block"><mi>y</mi></math></span> follows.</p>
<ul><li>Item <math display="block"><mi>w</mi></math> ends.</li><li>Next</li></ul>
<table><tr><th>A</th><th>B</th></tr>
<tr><td><math display="block"><mi>z</mi></math></td><td><math><mo>|</mo><mi>x</mi><mo>|</mo></math></td></tr></table>
<p>It costs $5, and <math><mi>x</mi></math> is free.</p>
<p>Elsewhere $3.</p>
</body></html>"#;
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = crate::rendering::render_markdown(&doc);
        assert!(markdown.contains("Let $$x$$ where x."), "got: {markdown}");
        assert!(markdown.contains("$$y$$ follows."), "got: {markdown}");
        assert!(markdown.contains("- Item $$w$$ ends.\n- Next"), "got: {markdown}");
        assert!(markdown.contains(r"| $$z$$ | $\|x\|$ |"), "got: {markdown}");
        assert!(markdown.contains(r"It costs \$5, and $x$ is free."), "got: {markdown}");
        assert!(markdown.contains("Elsewhere $3."), "got: {markdown}");
    }

    /// A table in a blockquote, as the converter writes it: every row after its `>` markers.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_pipes_are_escaped_on_a_quoted_table_row() {
        use crate::core::config::ExtractionConfig;
        let table = r#"<table><tr><th><math><mo>|</mo><mi>a</mi><mo>|</mo></math></th></tr>
<tr><td><math><mo>|</mo><mi>x</mi><mo>|</mo></math></td></tr></table>"#;
        let html = format!(
            "<html><body><blockquote>{table}</blockquote><blockquote><blockquote>{table}</blockquote></blockquote>\
<ol><li><blockquote>{table}</blockquote></li></ol></body></html>"
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = crate::rendering::render_markdown(&doc);
        for row in [
            r"> | $\|x\|$ |",
            r"> > | $\|x\|$ |",
            r"1. > | $\|a\|$",
            r"   > | $\|x\|$ |",
        ] {
            assert!(
                markdown.lines().any(|line| line.starts_with(row)),
                "{row} got: {markdown}"
            );
        }
        assert!(!markdown.contains("$|"), "got: {markdown}");
    }

    /// Other formats, the element tree and an unconvertible equation never see a placeholder.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_placeholders_stay_out_of_other_output() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Area <math><mi>a</mi><mo>&notanentity;</mo><mi>b</mi></math> and
<math><msup><mi>r</mi><mn>2</mn></msup></math> here.</p></body></html>"#;
        for output_format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Plain] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            };
            let doc = HtmlExtractor::new()
                .extract_content(html.as_bytes(), "text/html", &config)
                .await
                .expect("extraction failed");

            let rendered = match output_format {
                OutputFormat::Markdown => crate::rendering::render_markdown(&doc),
                OutputFormat::Djot => crate::rendering::render_djot(&doc),
                _ => String::new(),
            };
            assert!(!rendered.contains("XBERGMATH"), "{output_format:?} got: {rendered}");
            assert!(!rendered.contains("<!-- MathML"), "{output_format:?} got: {rendered}");
            assert_eq!(rendered.contains("$r^{2}$"), output_format == OutputFormat::Markdown);
            assert!(!rendered.contains("$a"), "{output_format:?} got: {rendered}");
            assert!(doc.elements.iter().all(|e| !e.text.contains("XBERGMATH")));
            let latex: Vec<&str> = doc
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(latex, vec!["r^{2}"], "{output_format:?}");
        }
    }

    /// A TeX annotation holding only a comment gives way to the presentation markup, and an
    /// equation that converts to nothing is dropped, in every format.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_comment_only_annotation_falls_back_in_every_format() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Note <math><semantics><mi>x</mi><annotation encoding="application/x-tex">% just a comment</annotation></semantics></math>, <math><semantics><mrow></mrow><annotation encoding="application/x-tex">% only a comment</annotation></semantics></math> and <math><mi>y</mi></math>.</p></body></html>"#;
        for output_format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Plain] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            };
            let doc = HtmlExtractor::new()
                .extract_content(html.as_bytes(), "text/html", &config)
                .await
                .expect("extraction failed");

            let latex: Vec<&str> = doc
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(latex, vec!["x", "y"], "{output_format:?}");
        }
    }

    /// The caller's security limits bound every MathML conversion, so a stricter limit drops the
    /// same equations from the element tree whatever the output format.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_formulas_honour_the_configured_limits_in_every_format() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><p>Let <math><mi>x</mi></math> and
<math><mi>abcdefghijklmnopqrstuvwxyz</mi></math> hold.</p></body></html>"#;
        for output_format in [OutputFormat::Markdown, OutputFormat::Djot, OutputFormat::Plain] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                security_limits: Some(SecurityLimits {
                    max_entity_length: 16,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let doc = HtmlExtractor::new()
                .extract_content(html.as_bytes(), "text/html", &config)
                .await
                .expect("extraction failed");

            let latex: Vec<&str> = doc
                .elements
                .iter()
                .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
                .map(|e| e.text.as_str())
                .collect();
            assert_eq!(latex, vec!["x"], "{output_format:?}");
        }
    }

    /// A MathML comment inside a TeX annotation stays in the escaped equation, so the tag
    /// after it never reaches the Markdown live.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_comment_in_an_annotation_cannot_unescape_a_tag() {
        use crate::core::config::ExtractionConfig;
        let html = concat!(
            r#"<html><body><p>See <math><semantics><mi>x</mi><annotation encoding="application/x-tex">"#,
            r#"&lt;!-- MathML: --&gt;&lt;img src=x onerror=y&gt;</annotation></semantics></math> now.</p>"#,
            r#"</body></html>"#,
        );
        let config = ExtractionConfig {
            output_format: OutputFormat::Markdown,
            ..Default::default()
        };
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &config)
            .await
            .expect("extraction failed");

        let markdown = crate::rendering::render_markdown(&doc);
        assert!(
            markdown.contains(r"$\<!-- MathML: -->\<img src=x onerror=y>$"),
            "got: {markdown}"
        );
        let escaped_once = |at: usize| markdown[..at].ends_with('\\') && !markdown[..at].ends_with(r"\\");
        assert!(
            markdown.match_indices("<img").all(|(at, _)| escaped_once(at)),
            "got: {markdown}"
        );
    }

    /// A rendered-equation image carries its source in `alt`, and the entities
    /// in it decode.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_tex_image_alt_becomes_a_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><img class="mwe-math-fallback-image-inline"
            alt="a &lt; b" src="eq.png"/></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["a < b"]);
    }

    /// An ordinary image is not an equation.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_plain_image_alt_is_not_a_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><img class="photo" alt="a cat" src="cat.png"/></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        assert!(
            !doc.elements
                .iter()
                .any(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
        );
    }

    /// MediaWiki ships one equation twice: the `math` element and a fallback
    /// image whose `alt` holds the same TeX. The second is a representation of
    /// the first, not another formula.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_mathml_and_its_fallback_image_are_one_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><span class="mwe-math-element">
            <math xmlns="http://www.w3.org/1998/Math/MathML"><semantics><mrow><mi>E</mi></mrow>
            <annotation encoding="application/x-tex">E=mc^{2}</annotation></semantics></math>
            <img class="mwe-math-fallback-image-inline" alt="{\displaystyle E=mc^{2}}" src="eq.png"/>
            </span></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["E=mc^{2}"], "the fallback image is the same equation");
    }

    /// `html-to-markdown-rs` 3.24.0 gives a standalone `<math>` its own structure node.
    /// The equation is already recovered from the source, so the node must not add a second
    /// `Formula` element for the same `<math>`.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_standalone_mathml_is_one_formula() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body><div>
            <math xmlns="http://www.w3.org/1998/Math/MathML" display="block">
            <semantics><mrow><mi>E</mi><mo>=</mo><mi>m</mi></mrow>
            <annotation encoding="application/x-tex">E=m</annotation></semantics></math>
            </div></body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(
            latex,
            vec!["E=m"],
            "the structure node must not report the formula twice"
        );
    }

    /// A page repeats a short formula legitimately, and each occurrence is its
    /// own equation.
    #[cfg(feature = "office")]
    #[tokio::test]
    async fn test_repeated_formulas_are_kept() {
        use crate::core::config::ExtractionConfig;
        let html = r#"<html><body>
            <p>Let <math xmlns="http://www.w3.org/1998/Math/MathML"><mi>n</mi></math> be even.</p>
            <p>Then <math xmlns="http://www.w3.org/1998/Math/MathML"><mi>n</mi></math> divides it.</p>
            </body></html>"#;
        let doc = HtmlExtractor::new()
            .extract_content(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .await
            .expect("extraction failed");

        let latex: Vec<&str> = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, crate::types::internal::ElementKind::Formula))
            .map(|e| e.text.as_str())
            .collect();
        assert_eq!(latex, vec!["n", "n"], "both occurrences are formulas");
    }

    fn config_with_html_element_cap(max_html_elements: usize) -> ExtractionConfig {
        ExtractionConfig {
            security_limits: Some(SecurityLimits {
                max_html_elements,
                ..SecurityLimits::default()
            }),
            ..ExtractionConfig::default()
        }
    }

    #[test]
    fn html_at_the_element_cap_is_extracted() {
        let html = "<html><body><p>one</p><p>two</p></body></html>";
        let doc = HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &config_with_html_element_cap(8))
            .expect("eight tags are within an eight-tag cap");
        let text: Vec<&str> = doc.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(text, vec!["one", "two"]);
    }

    #[test]
    fn html_over_the_element_cap_fails_before_conversion() {
        let html = "<html><body><p>one</p><p>two</p><p>three</p></body></html>";
        let error = HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &config_with_html_element_cap(8))
            .expect_err("ten tags exceed an eight-tag cap");
        let crate::XbergError::Security { message, source } = &error else {
            panic!("expected a security error, got {error:?}");
        };
        assert!(
            matches!(
                source.as_deref().and_then(|s| s.downcast_ref::<SecurityError>()),
                Some(SecurityError::TooManyHtmlElements { count: 10, max: 8 })
            ),
            "{error:?}"
        );
        assert!(message.contains("security_limits.max_html_elements"), "{message}");
    }

    /// Everything a caller can observe from an extraction, as one comparable string.
    fn observed_output(doc: &InternalDocument, format: &OutputFormat) -> String {
        let rendered = match format {
            OutputFormat::Markdown => Some(crate::rendering::render_markdown(doc)),
            OutputFormat::Djot => Some(crate::rendering::render_djot(doc)),
            _ => None,
        };
        let elements: Vec<String> = doc
            .elements
            .iter()
            .map(|e| format!("{:?}:{}", e.kind, e.text))
            .collect();
        let uris: Vec<String> = doc.uris.iter().map(|u| format!("{}|{:?}", u.url, u.label)).collect();
        let images: Vec<String> = doc
            .images
            .iter()
            .map(|i| {
                format!(
                    "{}:{}x{:?}:{}",
                    i.format,
                    i.data.len(),
                    i.width,
                    i.description.clone().unwrap_or_default()
                )
            })
            .collect();
        format!(
            "rendered={rendered:?}\nelements={elements:?}\ntables={:?}\nuris={uris:?}\nimages={images:?}",
            doc.tables
        )
    }

    const PINNED_PAGE: &str = concat!(
        "<html><head><title>Pinned</title></head><body><h1>Report</h1><p>Intro <b>bold</b> <a href=\"https://e.com\">link</a></p>",
        "<table><caption>Scores</caption><tr><th>Name</th><th>Score</th></tr><tr><td>A</td><td>1</td></tr></table>",
        "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==\" alt=\"a photo\">",
        "<img src=\"https://e.com/x.png\" alt=\"remote\"><p>End</p></body></html>"
    );

    #[test]
    fn should_pin_every_output_format_with_and_without_image_extraction() {
        let mut observed = String::new();
        for format in [
            OutputFormat::Markdown,
            OutputFormat::Plain,
            OutputFormat::Html,
            OutputFormat::Djot,
        ] {
            for extract_images in [false, true] {
                let config = ExtractionConfig {
                    output_format: format.clone(),
                    images: extract_images.then(|| crate::core::config::ImageExtractionConfig {
                        extract_images: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let doc = HtmlExtractor::new()
                    .extract_sync(PINNED_PAGE.as_bytes(), "text/html", &config)
                    .unwrap();
                observed.push_str(&format!(
                    "### {format:?} images={extract_images}\n{}\n",
                    observed_output(&doc, &format)
                ));
            }
        }
        assert_eq!(observed, include_str!("html/pinned_output.txt"));
    }

    const SVG_PAGE: &str = concat!(
        "<html><head><title>Svg</title></head><body><nav><svg aria-label=\"navsvg\"><circle r=\"2\"/></svg></nav>",
        "<h1>T</h1><p>a <svg aria-label=\"dot\" width=\"10\" height=\"10\"><circle cx=\"5\" cy=\"5\" r=\"4\"/></svg> b ",
        "<img src=\"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg==\" alt=\"pic\"></p>",
        "<table><tr><td><svg aria-label=\"cell\"><rect/></svg></td></tr></table>",
        "<footer><svg aria-label=\"foot\"><rect/></svg></footer></body></html>"
    );

    #[test]
    fn should_capture_inline_svg_and_data_uri_images_without_changing_the_text() {
        for format in [
            OutputFormat::Markdown,
            OutputFormat::Plain,
            OutputFormat::Html,
            OutputFormat::Djot,
        ] {
            let extract = |extract_images: bool| {
                let config = ExtractionConfig {
                    output_format: format.clone(),
                    images: extract_images.then(|| crate::core::config::ImageExtractionConfig {
                        extract_images: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                HtmlExtractor::new()
                    .extract_sync(SVG_PAGE.as_bytes(), "text/html", &config)
                    .unwrap()
            };
            let without = extract(false);
            let with = extract(true);
            assert!(without.images.is_empty(), "{format:?}");
            let described: Vec<(String, Option<String>)> = with
                .images
                .iter()
                .map(|i| (i.format.to_string(), i.description.clone()))
                .collect();
            let expected: Vec<(String, Option<String>)> =
                [("svg", "dot"), ("png", "pic"), ("svg", "cell"), ("svg", "foot")]
                    .iter()
                    .map(|(f, d)| (f.to_string(), Some(d.to_string())))
                    .collect();
            assert_eq!(described, expected, "{format:?}");
            assert_eq!(
                with.processing_warnings.len(),
                without.processing_warnings.len(),
                "{format:?}"
            );
            let text = |doc: &InternalDocument| -> Vec<String> {
                doc.elements
                    .iter()
                    .filter(|e| !matches!(e.kind, crate::types::internal::ElementKind::Image { .. }))
                    .map(|e| format!("{:?}:{}", e.kind, e.text))
                    .collect()
            };
            assert_eq!(text(&with), text(&without), "{format:?}");
            match format {
                OutputFormat::Markdown => assert_eq!(
                    crate::rendering::render_markdown(&with),
                    crate::rendering::render_markdown(&without)
                ),
                OutputFormat::Djot => assert_eq!(
                    crate::rendering::render_djot(&with),
                    crate::rendering::render_djot(&without)
                ),
                _ => {}
            }
        }
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::types::ImageKind;

        let content = format!(
            r#"<html><body><img src="data:image/png;base64,{}" alt="a"></body></html>"#,
            classification_fixture::png_base64()
        );

        let images = Some(crate::core::config::ImageExtractionConfig {
            extract_images: true,
            ..Default::default()
        });
        // The HTML converter supplies the dimensions, so only the entropy decode is refused. ~keep
        for (config, expected) in [
            (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
            (
                classification_fixture::limits_refusing_the_image(),
                (ImageKind::Unknown, 0.50),
            ),
        ] {
            let config = ExtractionConfig {
                images: images.clone(),
                ..config
            };
            let document = HtmlExtractor::new()
                .extract_content(content.as_bytes(), "text/html", &config)
                .await
                .expect("extraction should succeed");

            let image = &document.images[0];
            assert_eq!(
                (image.image_kind, image.kind_confidence),
                (Some(expected.0), Some(expected.1))
            );
        }
    }

    const LINKED_PAGE: &str = concat!(
        "<p>See <a href=\"https://example.org/q?a=1&amp;b=2\">here</a> now.</p>\n",
        "<p><a href=\"https://example.org/page\"><img src=\"https://example.org/i.png\" alt=\"An icon\"/></a></p>\n"
    );

    #[test]
    fn should_list_decoded_addresses_and_the_link_around_a_picture_in_uris() {
        let doc = HtmlExtractor::new()
            .extract_sync(LINKED_PAGE.as_bytes(), "text/html", &ExtractionConfig::default())
            .unwrap();
        let urls: Vec<&str> = doc.uris.iter().map(|uri| uri.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://example.org/q?a=1&b=2",
                "https://example.org/i.png",
                "https://example.org/page"
            ]
        );
    }

    #[test]
    fn should_count_the_address_of_a_link_for_every_picture_it_holds() {
        let page = |pictures: usize| {
            let address = "a".repeat(1000);
            let pictures = "<img src=\"i.png\" alt=\"i\"/>".repeat(pictures);
            format!("<p><a href=\"https://example.org/{address}\">{pictures}</a></p>")
        };
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_content_size: 20_000,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extract = |pictures| HtmlExtractor::new().extract_sync(page(pictures).as_bytes(), "text/html", &config);
        assert!(extract(3).is_ok());
        assert!(matches!(extract(100), Err(crate::XbergError::Security { .. })));
    }

    #[test]
    fn should_decode_a_link_address_and_title_once() {
        use crate::types::document_structure::AnnotationKind;

        let html = "<p><a href=\"https://example.org/?q=&amp;amp;&copy=2\" title=\"A &#38; B\">x</a></p>";
        let doc = HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .unwrap();
        let links: Vec<(&str, Option<&str>)> = doc
            .elements
            .iter()
            .flat_map(|element| &element.annotations)
            .filter_map(|annotation| match &annotation.kind {
                AnnotationKind::Link { url, title } => Some((url.as_str(), title.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(links, [("https://example.org/?q=&amp;&copy=2", Some("A & B"))]);
    }

    fn paragraphs_and_links(html: &str) -> Vec<(String, Vec<String>)> {
        HtmlExtractor::new()
            .extract_sync(html.as_bytes(), "text/html", &ExtractionConfig::default())
            .unwrap()
            .elements
            .into_iter()
            .filter(|element| matches!(element.kind, crate::types::internal::ElementKind::Paragraph))
            .map(|element| {
                let links = element
                    .annotations
                    .iter()
                    .filter_map(|annotation| match &annotation.kind {
                        crate::types::AnnotationKind::Link { url, .. } => Some(url.clone()),
                        _ => None,
                    });
                (element.text.to_string(), links.collect())
            })
            .collect()
    }

    #[test]
    fn should_not_give_a_picture_the_link_of_a_dropped_one() {
        let dropped = [
            r#"<nav><a href="https://example.org/a"><img src="i.png" alt="first"/></a></nav>"#,
            r#"<div hidden><a href="https://example.org/a"><img src="i.png" alt="first"/></a></div>"#,
        ];
        for dropped in dropped {
            let page = format!(r#"{dropped}<p><img src="i.png" alt="plain"/></p>"#);
            assert_eq!(
                paragraphs_and_links(&page),
                [("![plain](i.png)".to_owned(), vec![])],
                "{dropped}"
            );
        }
        let page = r#"<nav><a href="https://example.org/a"><img src="i.png" alt="first"/></a></nav>
            <p><a href="https://example.org/a"><img src="i.png" alt="second"/></a></p>"#;
        let link = "https://example.org/a".to_owned();
        assert_eq!(
            paragraphs_and_links(page),
            [("![second](i.png)".to_owned(), vec![link])]
        );
    }

    #[test]
    fn should_print_the_picture_of_a_table_cell_only_in_the_table() {
        let table = r#"<table><tr><td><a href="https://example.org/a"><img src="i.png" alt="cell"/></a></td>
            <td><a href="j.png">a plain link</a></td></tr></table>"#;
        assert_eq!(paragraphs_and_links(table), []);
        let page = format!(r#"{table}<p><img src="i.png" alt="below"/></p><p><img src="j.png" alt="other"/></p>"#);
        let texts: Vec<String> = paragraphs_and_links(&page).into_iter().map(|(text, _)| text).collect();
        assert_eq!(texts, ["![below](i.png)", "![other](j.png)"]);
    }

    #[test]
    fn should_not_give_a_lazy_or_srcset_picture_the_link_of_a_dropped_one() {
        for source in [r#"data-src="i.png""#, r#"srcset="i.png 1x""#] {
            let page = format!(
                r#"<nav><a href="https://example.org/a"><img src="i.png" alt="nav"/></a></nav>
                <p><img {source} alt="lazy"/></p>"#
            );
            assert_eq!(
                paragraphs_and_links(&page),
                [("![lazy](i.png)".to_owned(), vec![])],
                "{source}"
            );
        }
    }

    #[test]
    fn should_keep_the_link_of_a_picture_that_shares_its_address_with_a_dropped_one() {
        let page = r#"<div hidden><a href="https://example.org/a"><img src="i.png" alt="one"/></a></div>
            <p><a href="https://example.org/b"><img src="i.png" alt="two"/></a></p>"#;
        let link = "https://example.org/b".to_owned();
        assert_eq!(paragraphs_and_links(page), [("![two](i.png)".to_owned(), vec![link])]);
    }

    #[test]
    fn should_print_no_picture_again_after_a_table_that_writes_it() {
        for table in [
            r#"<table><tr><td><h4>Title</h4><table><tr><td><img src="i.png" alt="pic"/></td></tr></table></td></tr></table>"#,
            r#"<table><tr><td><img src="img(1).png" alt="pic"/></td></tr></table>"#,
            r#"<table><tr><td><img alt="pic"/></td></tr></table>"#,
        ] {
            assert_eq!(paragraphs_and_links(table), [], "{table}");
        }
    }

    #[test]
    fn should_keep_a_picture_that_a_cell_only_spells_as_text() {
        let page = r#"<table><tr><td>see ![x](i.png) here</td></tr></table><p><img src="i.png" alt="below"/></p>"#;
        let texts: Vec<String> = paragraphs_and_links(page).into_iter().map(|(text, _)| text).collect();
        assert_eq!(texts, ["![below](i.png)"]);
    }

    #[test]
    fn should_print_a_picture_after_a_table_that_writes_only_its_alt_text() {
        let table = r#"<table><tr><td><h4><img src="i.png" alt="pic"/></h4></td></tr></table>"#;
        assert_eq!(paragraphs_and_links(table), [("![pic](i.png)".to_owned(), vec![])]);
    }

    #[cfg(all(feature = "email", feature = "tokio-runtime"))]
    #[tokio::test]
    async fn should_keep_the_addresses_of_an_attached_page_in_the_message() {
        let message = format!(
            "From: a@example.com\r\nTo: b@example.com\r\nSubject: page\r\n\
             Content-Type: multipart/mixed; boundary=part\r\n\r\n\
             --part\r\nContent-Type: text/plain\r\n\r\nBody.\r\n\
             --part\r\nContent-Type: text/html\r\n\
             Content-Disposition: attachment; filename=\"page.html\"\r\n\r\n\
             {LINKED_PAGE}\r\n--part--\r\n"
        );
        for (output_format, link, picture) in [
            (
                OutputFormat::Markdown,
                "[here](https://example.org/q?a=1&b=2)",
                "[![An icon](https://example.org/i.png)](https://example.org/page)",
            ),
            (
                OutputFormat::Djot,
                "[here](https://example.org/q?a=1&b=2)",
                "[![An icon](https://example.org/i.png)](https://example.org/page)",
            ),
        ] {
            let config = ExtractionConfig {
                output_format: output_format.clone(),
                ..Default::default()
            };
            let result = crate::core::extractor::extract_bytes(message.as_bytes(), "message/rfc822", &config)
                .await
                .unwrap();
            let lines: Vec<&str> = result
                .content
                .lines()
                .filter(|line| line.contains("example.org/"))
                .collect();
            let expected = [format!("See {link} now."), picture.to_string()];
            assert_eq!(lines, expected, "{output_format:?}");
        }
    }
}

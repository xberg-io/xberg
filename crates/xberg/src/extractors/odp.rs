//! ODP (OpenDocument Presentation) extractor.
//!
//! OpenDocument Presentation files share the ODF ZIP + XML container with ODT,
//! but their body is `office:presentation > draw:page` (one page per slide)
//! rather than `office:text`. Slide text lives in
//! `draw:page > draw:frame > draw:text-box`, tables in
//! `draw:page > draw:frame > table:table`, and images in
//! `draw:page > draw:frame > draw:image`.
//!
//! To avoid duplicating parsing logic, this extractor reuses the ODT walker
//! [`build_internal_elements`] for each text box (it already handles
//! `text:p` / `text:h` / `text:list` / nested tables and inline images) and the
//! shared ODF helpers ([`build_style_map`], [`pre_extract_images`],
//! [`pre_extract_formulas`], [`extract_table_rows`]). Only the outer
//! slide → frame traversal and slide markers are ODP-specific.
//!
//! A slide's drawing content can also be a `draw:custom-shape` (and other
//! shape kinds) or a `draw:g` group holding further frames/shapes nested to
//! arbitrary depth — [`process_page_object`] recurses through all of that.
//!
//! Speaker notes (`presentation:notes`, a sibling of the drawing frames inside
//! each `draw:page`) are extracted separately from slide body text: the main
//! traversal walks the page's *direct-child* `draw:frame`/`draw:g` elements
//! only, never `descendants()`, so notes are never folded into slide content;
//! [`extract_odp_notes_text`] handles the `presentation:notes` sibling on its
//! own and the result lands as a distinct raw block.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extraction::office_metadata;
use crate::extraction::package::{Package, optional};
use crate::extractors::frontmatter_utils::{set_created_date, set_modified_date};
use crate::extractors::odt::{
    build_internal_elements, build_list_style_map, build_style_map, descendant_text, extract_table_rows,
    pre_extract_formulas, pre_extract_images,
};
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ExtractedImage;
use crate::types::Metadata;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata_keys;
use ahash::AHashMap;
use async_trait::async_trait;
use bytes::Bytes;
use roxmltree::Document;
use std::borrow::Cow;
use std::io::Cursor;

/// Canonical MIME type for OpenDocument Presentation files.
const ODP_MIME: &str = "application/vnd.oasis.opendocument.presentation";

/// ODF drawing namespace, used to resolve `draw:*` attributes.
const DRAWING_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
/// XLink namespace, used to resolve `xlink:href` on images.
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// Native Rust extractor for OpenDocument Presentation (`.odp`) files.
#[cfg_attr(alef, alef(skip))]
pub struct OdpExtractor;

impl OdpExtractor {
    /// Create a new ODP extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for OdpExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for OdpExtractor {
    fn name(&self) -> &str {
        "odp-extractor"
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

/// Count the `draw:page` slides an ODP's `content.xml` declares, without doing
/// any of the per-slide element-building work in [`build_internal_document`]'s
/// main loop below. Used by [`enforce_slide_limit`] (#1451) to reject an
/// oversized deck before that per-slide work starts.
fn count_odp_slides(root: roxmltree::Node) -> usize {
    root.children()
        .filter(|n| n.tag_name().name() == "body")
        .flat_map(|body| body.children().filter(|n| n.tag_name().name() == "presentation"))
        .flat_map(|presentation| presentation.children().filter(|n| n.tag_name().name() == "page"))
        .count()
}

/// Reject a presentation whose slide count exceeds `max_pages` before any
/// per-slide work (text/table/image extraction via `process_page_object`)
/// begins (#1451).
///
/// Unlike PPTX, an ODP's slide count is not available before parsing
/// `content.xml`: ODF has no separate manifest of per-slide archive entries, so
/// the count comes from a full XML parse either way. `count_odp_slides` reuses
/// the DOM `Document::parse` already produced and only counts `draw:page`
/// children -- cheap relative to `process_page_object`'s recursive walk of each
/// page's frames, shapes, tables, and images, which is what this guards.
fn enforce_slide_limit(slide_count: usize, max_pages: Option<usize>) -> Result<()> {
    Ok(crate::extractors::security::enforce_page_count(slide_count, max_pages)?)
}

/// Parse an ODP `content.xml` into an [`InternalDocument`], emitting one slide
/// marker per `draw:page` followed by that slide's text, tables, and images.
fn build_internal_document<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
    max_pages: Option<usize>,
    load_image_data: bool,
    include_comments: bool,
) -> crate::error::Result<InternalDocument> {
    let image_data = pre_extract_images(package, load_image_data)?;
    let formula_data = pre_extract_formulas(package, budget)?;

    crate::extractors::odt::ensure_content_is_not_encrypted(package, "odp", "OpenDocument Presentation")?;

    let Some(xml_content) = package.read_member_to_string("content.xml")? else {
        // Same defect as ODT's (#112), in the sibling extractor: a ZIP without
        // content.xml is not an ODF document at all, so returning `Ok` with an
        // empty document tells the caller "this is the presentation" for
        // something that isn't one. Fail loudly instead.
        return Err(crate::error::XbergError::parsing(
            "ODP archive is missing content.xml; this is not a valid OpenDocument Presentation file",
        ));
    };

    let doc = Document::parse(&xml_content)
        .map_err(|e| crate::error::XbergError::parsing(format!("Failed to parse content.xml: {}", e)))?;

    let root = doc.root_element();
    enforce_slide_limit(count_odp_slides(root), max_pages)?;

    let style_map = build_style_map(root);
    let list_style_map = build_list_style_map(root);
    let mut builder = InternalDocumentBuilder::new("odp");

    // Presentations carry no tracked changes; feed the shared ODT walker empty
    // collaboration state so its change-tracking arms are inert. ~keep
    let empty_changes = AHashMap::new();
    let mut revisions = Vec::new();

    let mut slide_number: u32 = 0;
    let mut nesting_truncated = false;
    for body in root.children().filter(|n| n.tag_name().name() == "body") {
        for presentation in body.children().filter(|n| n.tag_name().name() == "presentation") {
            for page in presentation.children().filter(|n| n.tag_name().name() == "page") {
                budget.step()?;
                slide_number += 1;

                let slide_name = page
                    .attribute((DRAWING_NS, "name"))
                    .or_else(|| page.attribute("draw:name"));
                builder.push_slide(slide_number, slide_name, None);

                // Direct-child frames/groups only — never descendants — so the
                // sibling `presentation:notes` element is not pulled into
                // slide text; `process_page_object` recurses into `draw:g`
                // (and nested frames within it) on its own (#116). ~keep
                for page_child in page.children() {
                    if matches!(page_child.tag_name().name(), "frame" | "g") {
                        process_page_object(
                            page_child,
                            0,
                            &mut nesting_truncated,
                            &mut builder,
                            &style_map,
                            &list_style_map,
                            &image_data,
                            &formula_data,
                            budget,
                            &empty_changes,
                            &mut revisions,
                            include_comments,
                        )?;
                    }
                }

                // Speaker notes (`presentation:notes`, #95): a sibling of the
                // slide's drawing frames, deliberately not visited by the loop
                // above. Flattened to a raw block (rather than folded into
                // slide body text) so it stays distinguishable from what's
                // actually shown on the slide.
                if let Some(notes_text) = page
                    .children()
                    .find(|n| n.tag_name().name() == "notes")
                    .and_then(extract_odp_notes_text)
                {
                    builder.push_raw_block("odp-speaker-notes", &notes_text, Some(slide_number));
                }
            }
        }
    }

    if nesting_truncated {
        builder.add_warning(crate::core::diagnostics::warning(
            "odp",
            format!(
                "Drawing objects are nested deeper than {MAX_DRAWING_NESTING} levels; the text below that depth \
                 was kept without its structure"
            ),
        ));
    }

    extract_odp_master_page_text(package, &mut builder)?;

    Ok(builder.build())
}

/// Deepest frame and group nesting read as drawing objects.
const MAX_DRAWING_NESTING: usize = 128;

/// Process one drawing object reached from a slide page: a `draw:frame`
/// (unwrapped to its content), a `draw:g` group (recursed into, arbitrarily
/// nested, #116), or a bare shape/table/image/object.
///
/// Shapes other than `draw:frame > draw:text-box` (custom shapes, rectangles,
/// ellipses, lines, connectors, ...) can carry their own `text:p` content
/// directly and were previously invisible to this walker entirely (#116).
#[allow(clippy::too_many_arguments)]
fn process_page_object(
    node: roxmltree::Node,
    depth: usize,
    nesting_truncated: &mut bool,
    builder: &mut InternalDocumentBuilder,
    style_map: &AHashMap<String, crate::extractors::odt::OdtStyleProps>,
    list_style_map: &AHashMap<String, bool>,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    budget: &mut SecurityBudget,
    empty_changes: &AHashMap<String, crate::extractors::odt::OdtChangeRegion>,
    revisions: &mut Vec<crate::types::revisions::DocumentRevision>,
    include_comments: bool,
) -> crate::error::Result<()> {
    match node.tag_name().name() {
        "frame" | "g" if depth >= MAX_DRAWING_NESTING => {
            let text = descendant_text(node).unwrap_or_default();
            let text = text.trim();
            if !text.is_empty() {
                budget.account_text(text.len())?;
                builder.push_paragraph(text, Vec::new(), None, None);
            }
            *nesting_truncated = true;
        }
        "frame" | "g" => {
            for child in node.children() {
                process_page_object(
                    child,
                    depth + 1,
                    nesting_truncated,
                    builder,
                    style_map,
                    list_style_map,
                    image_data,
                    formula_data,
                    budget,
                    empty_changes,
                    revisions,
                    include_comments,
                )?;
            }
        }
        "text-box" | "custom-shape" | "rect" | "ellipse" | "circle" | "line" | "polygon" | "polyline" | "path"
        | "connector" | "regular-polygon" | "measure" => {
            build_internal_elements(
                node,
                builder,
                style_map,
                list_style_map,
                image_data,
                formula_data,
                budget,
                empty_changes,
                revisions,
                include_comments,
            )?;
        }
        "table" => {
            let (cells, first_row_is_header) = extract_table_rows(node);
            if !cells.is_empty() {
                let cell_count: usize = cells.iter().map(|row| row.len()).sum();
                budget.add_cells(cell_count)?;
                let columns = first_row_is_header.then(|| cells[0].clone());
                builder.push_table_from_cells_with_header(&cells, first_row_is_header, columns, None, None);
            }
        }
        "image" => {
            push_frame_image(node, image_data, builder);
        }
        "object" | "object-ole" => {
            // An embedded object (#116): a MathML formula resolves through
            // the same lookup ODT uses; anything else (e.g. an embedded
            // spreadsheet) cannot be turned into text by this extractor, so
            // its loss must be surfaced rather than silently dropped, per
            // the extractor-warning convention in `core::diagnostics`.
            let href = node
                .attribute((XLINK_NS, "href"))
                .or_else(|| node.attribute("xlink:href"));
            let resolved = href.and_then(|h| formula_data.get(h.trim_start_matches("./")));
            if let Some(formula_text) = resolved {
                builder.push_formula(formula_text, None, None);
            } else {
                let message = match href {
                    Some(h) => format!("Embedded object '{h}' is not a formula and could not be extracted as text"),
                    None => "An embedded object could not be extracted as text".to_string(),
                };
                builder.add_warning(crate::core::diagnostics::warning("odp", message));
            }
        }
        _ => {}
    }
    Ok(())
}

/// Flatten a `presentation:notes` element's slide-like body into plain text
/// for a raw block (#95). Notes share the same `draw:page`-style shape
/// (`draw:frame > draw:text-box > text:p`) as the slide itself.
fn extract_odp_notes_text(notes: roxmltree::Node) -> Option<String> {
    let mut paragraphs = Vec::new();
    for frame in notes.descendants().filter(|n| n.tag_name().name() == "frame") {
        for text_box in frame.children().filter(|n| n.tag_name().name() == "text-box") {
            for p in text_box.children().filter(|n| matches!(n.tag_name().name(), "p" | "h")) {
                if let Some(text) = crate::extractors::odt::extract_node_text(p) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        paragraphs.push(trimmed.to_string());
                    }
                }
            }
        }
    }
    if paragraphs.is_empty() {
        None
    } else {
        Some(paragraphs.join("\n"))
    }
}

/// Extract any static text from `styles.xml`'s `style:master-page` elements
/// (#116) — slide masters commonly carry footer/placeholder text applied to
/// every slide that uses them, which was previously never visited by this
/// extractor.
fn extract_odp_master_page_text<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    builder: &mut InternalDocumentBuilder,
) -> crate::error::Result<()> {
    let Some(styles_xml) = optional(package.read_member_to_string("styles.xml"))?.flatten() else {
        return Ok(());
    };
    let Ok(doc) = Document::parse(&styles_xml) else {
        return Ok(());
    };

    for master_page in doc
        .root_element()
        .descendants()
        .filter(|n| n.tag_name().name() == "master-page")
    {
        let mut paragraphs = Vec::new();
        for p in master_page
            .descendants()
            .filter(|n| matches!(n.tag_name().name(), "p" | "h"))
        {
            if let Some(text) = crate::extractors::odt::extract_node_text(p) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    paragraphs.push(trimmed.to_string());
                }
            }
        }
        if !paragraphs.is_empty() {
            builder.push_raw_block("odp-master-page", &paragraphs.join("\n"), None);
        }
    }
    Ok(())
}

/// Resolve a `draw:image`'s referenced bytes from the pre-extracted image map
/// and push it onto the builder. Unresolvable references are skipped silently
/// (the ODT walker handles inline images; only page-level frame images land
/// here).
fn push_frame_image(
    image_node: roxmltree::Node,
    image_data: &AHashMap<String, (Bytes, String)>,
    builder: &mut InternalDocumentBuilder,
) {
    let href = image_node
        .attribute((XLINK_NS, "href"))
        .or_else(|| image_node.attribute("xlink:href"));
    let Some(href) = href else { return };
    let Some((data, format)) = image_data.get(href).cloned() else {
        return;
    };

    let image = ExtractedImage {
        data,
        format: Cow::Owned(format),
        source_path: Some(href.to_string()),
        image_kind: None,
        kind_confidence: None,
        ..Default::default()
    };
    let idx = builder.push_image(None, image, None, None);
    let mut attrs = AHashMap::with_capacity(1);
    attrs.insert("src".to_string(), href.to_string());
    builder.set_attributes(idx, attrs);
}

fn extract_odp_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    tracing::debug!(format = "odp", size_bytes = content.len(), "extraction starting");
    let limits = config.security_limits.clone().unwrap_or_default();

    let mut package = Package::open(Cursor::new(content), &limits)?;

    let mut budget = SecurityBudget::from_config(config);
    let max_pages = config.security_limits.as_ref().and_then(|limits| limits.max_pages);
    let include_comments = config
        .content_filter
        .as_ref()
        .is_none_or(|filter| filter.include_comments);
    let mut doc = build_internal_document(
        &mut package,
        &mut budget,
        max_pages,
        config.needs_image_data(),
        include_comments,
    )?;
    for image in &mut doc.images {
        let (kind, confidence) = crate::extraction::image_kind::classify_extracted(
            &image.data,
            &image.format,
            image.width,
            image.height,
            &limits,
        );
        image.image_kind = Some(kind);
        image.kind_confidence = Some(confidence);
    }
    doc.mime_type = mime_type.to_string();

    let mut metadata_map = AHashMap::new();

    // ODP `meta.xml` uses the same ODF metadata schema as ODT. ~keep
    let properties = office_metadata::read_properties(&mut package, "meta.xml", office_metadata::parse_odt_properties);
    if let Some(props) = optional(properties)? {
        if let Some(title) = props.title {
            metadata_map.insert(Cow::Borrowed(metadata_keys::TITLE), serde_json::Value::String(title));
        }
        if let Some(creator) = props.creator {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::AUTHORS),
                serde_json::Value::Array(vec![serde_json::Value::String(creator.clone())]),
            );
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::CREATED_BY),
                serde_json::Value::String(creator),
            );
        }
        if let Some(initial_creator) = props.initial_creator {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::INITIAL_CREATOR),
                serde_json::Value::String(initial_creator),
            );
        }
        if let Some(subject) = props.subject {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::SUBJECT),
                serde_json::Value::String(subject),
            );
        }
        if let Some(keywords) = props.keywords {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::KEYWORDS),
                serde_json::Value::String(keywords),
            );
        }
        if let Some(description) = props.description {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::DESCRIPTION),
                serde_json::Value::String(description),
            );
        }
        if let Some(creation_date) = props.creation_date {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::CREATED_AT),
                serde_json::Value::String(creation_date),
            );
        }
        if let Some(date) = props.date {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::MODIFIED_AT),
                serde_json::Value::String(date),
            );
        }
        if let Some(language) = props.language {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::LANGUAGE),
                serde_json::Value::String(language),
            );
        }
        if let Some(generator) = props.generator {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::GENERATOR),
                serde_json::Value::String(generator),
            );
        }
        if let Some(editing_duration) = props.editing_duration {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::EDITING_DURATION),
                serde_json::Value::String(editing_duration),
            );
        }
        if let Some(editing_cycles) = props.editing_cycles {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::EDITING_CYCLES),
                serde_json::Value::String(editing_cycles),
            );
        }
        if let Some(page_count) = props.page_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::PAGE_COUNT),
                serde_json::Value::Number(page_count.into()),
            );
        }
        if let Some(word_count) = props.word_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::WORD_COUNT),
                serde_json::Value::Number(word_count.into()),
            );
        }
        if let Some(character_count) = props.character_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::CHARACTER_COUNT),
                serde_json::Value::Number(character_count.into()),
            );
        }
        if let Some(paragraph_count) = props.paragraph_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::PARAGRAPH_COUNT),
                serde_json::Value::Number(paragraph_count.into()),
            );
        }
        if let Some(table_count) = props.table_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::TABLE_COUNT),
                serde_json::Value::Number(table_count.into()),
            );
        }
        if let Some(image_count) = props.image_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::IMAGE_COUNT),
                serde_json::Value::Number(image_count.into()),
            );
        }
    }

    let title = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::TITLE))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let subject = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::SUBJECT))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let authors = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::AUTHORS))
        .and_then(|v| {
            v.as_array()
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        });
    let created_by = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::CREATED_BY))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let created_at = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::CREATED_AT))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let modified_at = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::MODIFIED_AT))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let language = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::LANGUAGE))
        .and_then(|v| v.as_str().map(|s| s.to_string()));
    let keywords = metadata_map
        .remove(&Cow::Borrowed(metadata_keys::KEYWORDS))
        .and_then(|v| {
            v.as_str().map(|s| {
                s.split(',')
                    .map(|k| k.trim().to_string())
                    .filter(|k| !k.is_empty())
                    .collect()
            })
        });

    doc.metadata = Metadata {
        title,
        subject,
        authors,
        keywords,
        language,
        created_by,
        additional: metadata_map,
        ..Default::default()
    };
    if let Some(raw) = &created_at {
        set_created_date(&mut doc.metadata, raw);
    }
    if let Some(raw) = &modified_at {
        set_modified_date(&mut doc.metadata, raw);
    }

    if let Some(ref filter) = config.content_filter {
        doc.apply_furniture_filter(filter);
    }

    tracing::debug!(
        element_count = doc.elements.len(),
        format = "odp",
        "extraction complete"
    );
    Ok(doc)
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for OdpExtractor {
    #[cfg_attr(
        feature = "otel",
        tracing::instrument(
            skip(self, content, config),
            fields(
                { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
                { crate::telemetry::conventions::DOCUMENT_SIZE_BYTES } = content.len(),
            )
        )
    )]
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_odp_sync(content, mime_type, config)
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::core::io::extract_path_blocking(path, mime_type, config, extract_odp_sync).await
    }

    fn is_cpu_bound(&self) -> bool {
        true
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[ODP_MIME]
    }

    fn priority(&self) -> i32 {
        60
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal::ElementKind;
    use std::io::Write;

    /// Wrap a presentation body fragment into a valid in-memory `.odp` ZIP for
    /// deterministic, network-free extraction tests. `body_inner` is placed
    /// inside `<office:presentation>`.
    fn odp_bytes(body_inner: &str) -> Vec<u8> {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:presentation>{body_inner}</office:presentation>
  </office:body>
</office:document-content>"#
        );

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            // The `mimetype` entry must be first and stored uncompressed per the ODF spec. ~keep
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(ODP_MIME.as_bytes()).unwrap();

            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("content.xml", deflated).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        buf
    }

    #[test]
    fn a_content_part_over_the_configured_limit_is_a_security_error() {
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_content_size: 64,
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = extract_odp_sync(
            &minimal_odp(),
            "application/vnd.oasis.opendocument.presentation",
            &config,
        )
        .unwrap_err();

        assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
    }

    #[test]
    fn an_oversized_optional_part_is_a_security_error() {
        use crate::extraction::package::test_support::{pad_member, tight_limits};

        let content_xml = r#"<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:body><office:presentation>
    <draw:page draw:name="One"><draw:frame><draw:image xlink:href="Pictures/photo.png"/></draw:frame></draw:page>
  </office:presentation></office:body>
</office:document-content>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in [
            ("content.xml", content_xml),
            ("META-INF/manifest.xml", "<manifest/>"),
            ("meta.xml", "<document-meta/>"),
            ("styles.xml", "<document-styles/>"),
            (
                "Object 1/content.xml",
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>x</mi></math>"#,
            ),
            ("Pictures/photo.png", "picture"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        let odp = zip.finish().unwrap().into_inner();
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig::default()),
            security_limits: Some(tight_limits()),
            ..Default::default()
        };
        let extract = |data: &[u8]| extract_odp_sync(data, ODP_MIME, &config);
        let intact = extract(&odp).expect("the presentation reads under the limit");
        assert_eq!(intact.images.len(), 1);

        for part in [
            "META-INF/manifest.xml",
            "meta.xml",
            "styles.xml",
            "Object 1/content.xml",
            "Pictures/photo.png",
        ] {
            let result = extract(&pad_member(&odp, part));
            assert!(
                matches!(result, Err(crate::XbergError::Security { .. })),
                "{part}: {:?}",
                result.map(|document| document.elements.len())
            );
        }
    }

    #[test]
    fn an_encrypted_presentation_is_reported_as_encrypted() {
        let manifest = r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
            <manifest:file-entry manifest:full-path="content.xml"><manifest:encryption-data/></manifest:file-entry>
        </manifest:manifest>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            ("META-INF/manifest.xml", manifest.as_bytes()),
            ("content.xml", &[0x00, 0x9c, 0x3e][..]),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zip, bytes).unwrap();
        }
        let content = zip.finish().unwrap().into_inner();

        let error = extract_odp_sync(
            &content,
            "application/vnd.oasis.opendocument.presentation",
            &ExtractionConfig::default(),
        )
        .unwrap_err();

        assert!(
            matches!(&error, crate::XbergError::Encrypted { format, .. } if format == "odp"),
            "{error:?}"
        );
    }

    #[test]
    fn should_keep_the_text_of_groups_past_the_nesting_depth() {
        let body = format!(
            r#"<draw:page draw:name="Deep">{}<draw:frame><draw:text-box><text:p><text:span>sp</text:span><text:span>lit</text:span><text:s/>a<text:tab/>b<text:line-break/>c</text:p><text:p>two</text:p></draw:text-box></draw:frame>{}</draw:page>"#,
            "<draw:g>".repeat(20_000),
            "</draw:g>".repeat(20_000),
        );
        let bytes = odp_bytes(&body);

        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut package = Package::open(Cursor::new(bytes.as_slice()), &Default::default()).expect("package");
                let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
                let document = build_internal_document(&mut package, &mut budget, None, false, true).expect("parses");

                let paragraphs: Vec<&str> = document
                    .elements
                    .iter()
                    .filter(|element| element.kind == ElementKind::Paragraph)
                    .map(|element| element.text.as_str())
                    .collect();
                assert_eq!(paragraphs, ["split a\tb\nc\ntwo"]);
                assert_eq!(document.processing_warnings.len(), 1);
            })
            .expect("spawn")
            .join()
            .expect("parsing returns");
    }

    #[test]
    fn should_keep_the_text_of_speaker_notes_past_the_nesting_depth() {
        let body = format!(
            r#"<draw:page draw:name="Deep"><presentation:notes xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"><draw:frame><draw:text-box><text:p>{}deep{}</text:p></draw:text-box></draw:frame></presentation:notes></draw:page>"#,
            "<text:span>".repeat(20_000),
            "</text:span>".repeat(20_000),
        );
        let bytes = odp_bytes(&body);

        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut package = Package::open(Cursor::new(bytes.as_slice()), &Default::default()).expect("package");
                let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
                let document = build_internal_document(&mut package, &mut budget, None, false, true).expect("parses");

                let notes: Vec<&str> = document
                    .elements
                    .iter()
                    .filter(|element| element.kind == ElementKind::RawBlock)
                    .map(|element| element.text.as_str())
                    .collect();
                assert_eq!(notes, ["deep"]);
            })
            .expect("spawn")
            .join()
            .expect("parsing returns");
    }

    /// A minimal single-slide deck with one text box.
    fn minimal_odp() -> Vec<u8> {
        odp_bytes(
            r#"<draw:page draw:name="Intro"><draw:frame><draw:text-box>
                 <text:p>Hello Slide</text:p>
               </draw:text-box></draw:frame></draw:page>"#,
        )
    }

    fn odp_with_picture() -> Vec<u8> {
        odp_with_picture_bytes(&[0x89, b'P', b'N', b'G', 1, 2, 3, 4].repeat(32))
    }

    fn odp_with_picture_bytes(picture: &[u8]) -> Vec<u8> {
        let content_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:body><office:presentation>
    <draw:page draw:name="One"><draw:frame><draw:image xlink:href="Pictures/photo.png"/></draw:frame></draw:page>
  </office:presentation></office:body>
</office:document-content>"#;
        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(ODP_MIME.as_bytes()).unwrap();
            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("content.xml", deflated).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            zip.start_file("Pictures/photo.png", deflated).unwrap();
            zip.write_all(picture).unwrap();
            zip.finish().unwrap();
        }
        buf
    }

    /// GH#3890: the picture is listed with its package path but its bytes are read only when
    /// image data is requested (extraction, embedded-image OCR, captioning or QR codes).
    #[tokio::test]
    async fn test_odp_reads_picture_bytes_only_when_image_data_is_requested() {
        let bytes = odp_with_picture();
        let extractor = OdpExtractor::new();

        let default = extractor
            .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
            .await
            .unwrap();
        assert_eq!(default.images.len(), 1);
        assert!(default.images[0].data.is_empty());
        assert_eq!(default.images[0].format, "png");
        assert_eq!(default.images[0].source_path.as_deref(), Some("Pictures/photo.png"));

        let requested = [
            ExtractionConfig {
                images: Some(crate::core::config::ImageExtractionConfig::default()),
                ..Default::default()
            },
            ExtractionConfig {
                ocr: Some(crate::core::config::OcrConfig::default()),
                ..Default::default()
            },
        ];
        for config in requested {
            assert!(config.needs_image_data());
            let doc = extractor.extract_content(&bytes, ODP_MIME, &config).await.unwrap();
            assert_eq!(doc.images.len(), 1);
            assert!(!doc.images[0].data.is_empty());
        }
    }

    #[tokio::test]
    async fn should_classify_the_pictures_it_extracts() {
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig::default()),
            ..Default::default()
        };

        let document = OdpExtractor::new()
            .extract_content(&odp_with_picture(), ODP_MIME, &config)
            .await
            .expect("ODP extraction should succeed");

        // The payload has no readable image header, so no size rule applies to it.
        let kinds: Vec<_> = document
            .images
            .iter()
            .map(|image| (image.image_kind, image.kind_confidence))
            .collect();
        assert_eq!(kinds, [(Some(crate::types::ImageKind::Unknown), Some(0.0))]);
    }

    #[tokio::test]
    async fn should_follow_include_comments_for_text_box_annotations() {
        let bytes = odp_bytes(
            r#"<draw:page draw:name="One"><draw:frame><draw:text-box><text:p>Body<office:annotation><text:p>Reviewer note</text:p></office:annotation></text:p></draw:text-box></draw:frame></draw:page>"#,
        );
        for (include_comments, expected) in [(true, 1), (false, 0)] {
            let config = ExtractionConfig {
                content_filter: Some(crate::core::config::ContentFilterConfig {
                    include_comments,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let document = OdpExtractor::new()
                .extract_content(&bytes, ODP_MIME, &config)
                .await
                .expect("ODP extraction should succeed");

            let comments = document
                .elements
                .iter()
                .filter(|element| element.text == "Reviewer note")
                .count();
            assert_eq!(comments, expected, "include_comments={include_comments}");
            assert!(document.elements.iter().any(|element| element.text == "Body"));
        }
    }

    #[tokio::test]
    async fn should_mark_a_header_row_only_when_the_table_declares_one() {
        let row = |text: &str| {
            format!("<table:table-row><table:table-cell><text:p>{text}</text:p></table:table-cell></table:table-row>")
        };
        let bytes = odp_bytes(&format!(
            r#"<draw:page draw:name="One"><draw:frame><table:table><table:table-header-rows>{}</table:table-header-rows>{}</table:table></draw:frame><draw:frame><table:table>{}{}</table:table></draw:frame></draw:page>"#,
            row("Name"),
            row("Anna"),
            row("Ben"),
            row("Cleo"),
        ));

        let document = OdpExtractor::new()
            .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
            .await
            .expect("ODP extraction should succeed");

        assert_eq!(
            document
                .tables
                .iter()
                .map(|table| (table.has_header, table.columns.clone()))
                .collect::<Vec<_>>(),
            [(true, Some(vec!["Name".to_string()])), (false, None)]
        );
    }

    /// The dates a package states come out as RFC 3339, and text that is no date is kept apart.
    #[tokio::test]
    async fn should_publish_document_dates_as_rfc_3339_or_not_at_all() {
        for (stated, published, kept) in [
            ("2024-01-15T10:30:00", Some("2024-01-15T10:30:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let meta_xml = format!(
                r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><meta:creation-date>{stated}</meta:creation-date><dc:date>{stated}</dc:date></office:meta></office:document-meta>"#
            );
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let options = zip::write::FileOptions::<()>::default();
            for (name, xml) in [
                (
                    "content.xml",
                    r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:presentation/></office:body></office:document-content>"#,
                ),
                ("meta.xml", meta_xml.as_str()),
            ] {
                zip.start_file(name, options).expect("part");
                std::io::Write::write_all(&mut zip, xml.as_bytes()).expect("part bytes");
            }
            let bytes = zip.finish().expect("archive").into_inner();
            let document = OdpExtractor::new()
                .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
                .await
                .expect("extraction should succeed");

            let metadata = document.metadata;
            assert_eq!(metadata.created_at.as_deref(), published, "{stated}");
            assert_eq!(metadata.modified_at.as_deref(), published, "{stated}");
            for key in ["source_date", "source_modified_date"] {
                let value = metadata.additional.get(key).and_then(|value| value.as_str());
                assert_eq!(value, kept, "{stated} {key}");
            }
        }
    }

    #[tokio::test]
    async fn test_odp_extracts_slide_text() {
        let bytes = minimal_odp();
        let extractor = OdpExtractor::new();
        let doc = extractor
            .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
            .await
            .expect("ODP extraction should succeed");

        let has_text = doc.elements.iter().any(|e| e.text.contains("Hello Slide"));
        assert!(has_text, "extracted content should contain the slide's text");

        let slide_count = doc
            .elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::Slide { .. }))
            .count();
        assert_eq!(slide_count, 1, "one draw:page should yield one slide marker");
    }

    #[tokio::test]
    async fn test_odp_extracts_table_cells() {
        // A slide whose frame holds a table (draw:frame > table:table), the
        // real-world nesting — a sibling of text boxes, not inside one. ~keep
        let bytes = odp_bytes(
            r#"<draw:page draw:name="Data"><draw:frame><table:table>
                 <table:table-row>
                   <table:table-cell><text:p>A1</text:p></table:table-cell>
                   <table:table-cell><text:p>B1</text:p></table:table-cell>
                 </table:table-row>
               </table:table></draw:frame></draw:page>"#,
        );
        let doc = OdpExtractor::new()
            .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
            .await
            .expect("ODP extraction should succeed");

        assert!(
            doc.elements.iter().any(|e| matches!(e.kind, ElementKind::Table { .. })),
            "the table frame should produce a Table element"
        );
        assert!(
            doc.tables.iter().any(|t| t.cells.iter().flatten().any(|c| c == "A1"))
                && doc.tables.iter().any(|t| t.cells.iter().flatten().any(|c| c == "B1")),
            "table cell text A1/B1 should be extracted"
        );
    }

    /// Confirms that ODP inherits the ODT formula (MathML→LaTeX) pipeline for
    /// free, since it reuses `pre_extract_formulas`/`build_internal_elements`.
    #[tokio::test]
    async fn test_odp_extracts_embedded_formula_as_latex() {
        let content_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:body>
    <office:presentation><draw:page draw:name="Formula"><draw:frame><draw:text-box>
      <text:p><draw:frame><draw:object xlink:href="./Object 1"/></draw:frame></text:p>
    </draw:text-box></draw:frame></draw:page></office:presentation>
  </office:body>
</office:document-content>"#;
        let formula_content_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<math xmlns="http://www.w3.org/1998/Math/MathML">
  <msup><mi>x</mi><mn>2</mn></msup>
</math>"#;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(ODP_MIME.as_bytes()).unwrap();

            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("content.xml", deflated).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            zip.start_file("Object 1/content.xml", deflated).unwrap();
            zip.write_all(formula_content_xml.as_bytes()).unwrap();
            zip.finish().unwrap();
        }

        let doc = OdpExtractor::new()
            .extract_content(&buf, ODP_MIME, &ExtractionConfig::default())
            .await
            .expect("ODP extraction should succeed");

        let formula = doc
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::Formula))
            .expect("expected a Formula element");
        assert_eq!(formula.text, "x^{2}");
    }

    #[tokio::test]
    async fn test_odp_extractor_supports_odp_mime() {
        let extractor = OdpExtractor::new();
        assert!(extractor.supported_mime_types().contains(&ODP_MIME));
    }

    #[tokio::test]
    async fn test_odp_extractor_plugin_interface() {
        let extractor = OdpExtractor::new();
        assert_eq!(extractor.name(), "odp-extractor");
        assert_eq!(extractor.priority(), 60);
        extractor.initialize().expect("initialize should succeed");
        extractor.shutdown().expect("shutdown should succeed");
    }

    #[tokio::test]
    async fn test_odp_extractor_default() {
        let a = OdpExtractor::new();
        let b = OdpExtractor;
        assert_eq!(a.name(), b.name());
    }

    /// Fixture-backed smoke test over the real `.odp` files in
    /// `test_documents/odp/`. Skips cleanly when the fixtures are absent (the
    /// directory is a git submodule that may not be checked out).
    #[tokio::test]
    async fn test_odp_real_fixtures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/odp");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };

        let extractor = OdpExtractor::new();
        let mut files = 0usize;
        let mut any_text = false;
        let mut any_slide = false;
        let mut any_table = false;

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("odp") {
                continue;
            }
            files += 1;
            let bytes = std::fs::read(&path).expect("failed to read fixture");
            let doc = extractor
                .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
                .await
                .unwrap_or_else(|e| panic!("extraction failed for {}: {e}", path.display()));

            if doc.elements.iter().any(|e| !e.text.trim().is_empty()) {
                any_text = true;
            }
            if doc.elements.iter().any(|e| matches!(e.kind, ElementKind::Slide { .. })) {
                any_slide = true;
            }
            if doc.elements.iter().any(|e| matches!(e.kind, ElementKind::Table { .. })) {
                any_table = true;
            }
        }

        if files == 0 {
            return;
        }
        assert!(any_text, "at least one .odp fixture should yield non-empty text");
        assert!(any_slide, "at least one .odp fixture should yield a slide marker");
        assert!(
            any_table,
            "at least one .odp fixture (with_table.odp) should yield a table"
        );
    }

    /// A three-slide deck, for exercising `max_pages` independent of the
    /// single-slide `minimal_odp` fixture.
    fn three_slide_odp() -> Vec<u8> {
        odp_bytes(concat!(
            r#"<draw:page draw:name="One"><draw:frame><draw:text-box><text:p>Slide 1</text:p></draw:text-box></draw:frame></draw:page>"#,
            r#"<draw:page draw:name="Two"><draw:frame><draw:text-box><text:p>Slide 2</text:p></draw:text-box></draw:frame></draw:page>"#,
            r#"<draw:page draw:name="Three"><draw:frame><draw:text-box><text:p>Slide 3</text:p></draw:text-box></draw:frame></draw:page>"#,
        ))
    }

    /// #1451: `max_pages` must reject a presentation once its slide count is
    /// known, before any per-slide work (`process_page_object`) begins. Against
    /// unfixed code `build_internal_document` takes no `max_pages` parameter and
    /// nothing calls `enforce_slide_limit`, so this fails to compile; once wired
    /// up but not enforced, `extract_content` would return `Ok` with 3 slides
    /// instead of the expected `SecurityError::TooManyPages`.
    #[tokio::test]
    async fn test_odp_extract_content_rejects_presentation_exceeding_max_pages() {
        let bytes = three_slide_odp();
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_pages: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = OdpExtractor::new().extract_content(&bytes, ODP_MIME, &config).await;
        let error = result.expect_err("a presentation with more slides than max_pages must be rejected");
        let message = error.to_string();
        assert!(
            message.contains("too many pages") || message.contains("max_pages"),
            "error must name the limit that was hit: {message}"
        );
    }

    /// A presentation exactly at the configured `max_pages` ceiling must extract
    /// in full -- the off-by-one boundary case #1451 asked to get right.
    #[tokio::test]
    async fn test_odp_extract_content_succeeds_when_slide_count_is_at_max_pages() {
        let bytes = three_slide_odp();
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_pages: Some(3),
                ..Default::default()
            }),
            ..Default::default()
        };

        let doc = OdpExtractor::new()
            .extract_content(&bytes, ODP_MIME, &config)
            .await
            .expect("a presentation exactly at max_pages must extract fully, not be rejected");
        assert!(
            doc.elements.iter().any(|e| e.text.contains("Slide 3")),
            "extraction at the boundary must still produce every slide's content"
        );
    }

    /// The default `SecurityLimits` (`max_pages: None`) must never reject a
    /// multi-slide presentation: a real ceiling here is opt-in.
    #[tokio::test]
    async fn test_odp_extract_content_succeeds_with_default_max_pages() {
        let bytes = three_slide_odp();
        let result = OdpExtractor::new()
            .extract_content(&bytes, ODP_MIME, &ExtractionConfig::default())
            .await;
        assert!(
            result.is_ok(),
            "default security limits must not reject a normal multi-slide presentation: {:?}",
            result.err()
        );
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::ImageKind;

        let odp = odp_with_picture_bytes(&classification_fixture::png());

        for (limits, expected) in [
            (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
            (
                classification_fixture::limits_refusing_the_image(),
                (ImageKind::Unknown, 0.0),
            ),
        ] {
            let config = ExtractionConfig {
                images: Some(crate::core::config::ImageExtractionConfig::default()),
                use_cache: false,
                ..limits
            };
            let document = OdpExtractor::new()
                .extract_content(&odp, ODP_MIME, &config)
                .await
                .expect("extraction should succeed");

            let kinds: Vec<_> = document
                .images
                .iter()
                .map(|image| (image.image_kind, image.kind_confidence))
                .collect();
            assert_eq!(kinds, [(Some(expected.0), Some(expected.1))]);
        }
    }
}

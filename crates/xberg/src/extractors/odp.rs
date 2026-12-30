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
//! Alternative text (`svg:title`, `svg:desc`) describes the image of its object,
//! or is a paragraph of its own where the object holds none. Header, footer and
//! fixed date declarations are written once each, after the slides. Header and
//! footer declarations and placeholders are on the `Header` and `Footer` content
//! layers. A comment on a slide follows the slide's content, and the target of a
//! `draw:a` is a URI of the document.
//!
//! Speaker notes (`presentation:notes`, a sibling of the drawing frames inside
//! each `draw:page`) are extracted separately from slide body text: the main
//! traversal walks the page's *direct children*, never `descendants()`, and
//! skips the notes, so they are never folded into slide content;
//! [`odp_text_paragraphs`] reads them on its own. Notes and master-page text
//! are ordinary paragraphs carrying a [`ROLE_ATTRIBUTE`].

use crate::Result;
use crate::core::config::{ContentFilterConfig, ExtractionConfig};
use crate::extraction::odf::{
    OdtStyleProps, build_list_style_map, build_style_map, descendant_text, extract_node_text,
};
use crate::extraction::office_metadata;
use crate::extraction::package::{Package, optional};
use crate::extractors::frontmatter_utils::{set_created_date, set_modified_date};
use crate::extractors::odt::{
    build_internal_elements, extract_table_rows, odf_link_uri, pre_extract_formulas, pre_extract_images,
    push_odt_comment,
};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::SecurityBudget;
use crate::types::ExtractedImage;
use crate::types::Metadata;
use crate::types::document_structure::ContentLayer;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata_keys;
use ahash::AHashMap;
use async_trait::async_trait;
use bytes::Bytes;
use roxmltree::Document;
use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Cursor;

/// Canonical MIME type for OpenDocument Presentation files.
const ODP_MIME: &str = "application/vnd.oasis.opendocument.presentation";

/// ODF drawing namespace, used to resolve `draw:*` attributes.
const DRAWING_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
/// Attribute marking a paragraph that is not part of a slide's own text.
const ROLE_ATTRIBUTE: &str = "role";
/// ODF presentation namespace, used to resolve `presentation:class` on placeholders.
const PRESENTATION_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0";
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
    Ok(crate::security::enforce_page_count(slide_count, max_pages)?)
}

/// Parse an ODP `content.xml` into an [`InternalDocument`], emitting one slide
/// marker per `draw:page` followed by that slide's text, tables, and images.
#[cfg(test)]
fn build_internal_document<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
    max_pages: Option<usize>,
    load_image_data: bool,
    include_comments: bool,
) -> crate::error::Result<InternalDocument> {
    build_internal_document_with_objects(package, budget, max_pages, load_image_data, include_comments, None)
}

fn build_internal_document_with_objects<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
    max_pages: Option<usize>,
    load_image_data: bool,
    include_comments: bool,
    objects: Option<(&mut super::odt::EmbeddedOdfObjects, &ExtractionConfig)>,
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

    // Read through the same bounded package used for the presentation. Only
    // verified OLE members suppress the generic unsupported-object warning.
    let (read_objects, object_warnings) = match objects {
        Some((objects, config)) => {
            let names = crate::extractors::odt::embedded_ole::referenced_objects(root, config);
            let (read, warnings) =
                crate::extraction::ooxml_embedded::read_referenced_ole_objects(package, names, "odp", config);
            let names = read.iter().map(|(name, _)| name.clone()).collect::<HashSet<_>>();
            *objects = read;
            (names, warnings)
        }
        None => (HashSet::new(), Vec::new()),
    };
    let style_map = build_style_map(root);
    let list_style_map = build_list_style_map(root);
    let mut builder = InternalDocumentBuilder::new("odp");

    // Presentations carry no tracked changes; feed the shared ODT walker empty
    // collaboration state so its change-tracking arms are inert. ~keep
    let empty_changes = AHashMap::new();
    let mut revisions = Vec::new();

    let mut slide_number: u32 = 0;
    let mut nesting_truncated = false;
    let mut comment_counter = 0u32;
    for body in root.children().filter(|n| n.tag_name().name() == "body") {
        for presentation in body.children().filter(|n| n.tag_name().name() == "presentation") {
            for page in presentation.children().filter(|n| n.tag_name().name() == "page") {
                budget.step()?;
                slide_number += 1;

                let slide_name = page
                    .attribute((DRAWING_NS, "name"))
                    .or_else(|| page.attribute("draw:name"));
                builder.push_slide(slide_number, slide_name, None);
                push_alt_text(page, &mut builder, budget)?;

                // Direct children only — never descendants — so the
                // `presentation:notes` element is not pulled into slide text;
                // `process_page_object` recurses into `draw:g` (and nested
                // frames within it) on its own (#116). ~keep
                for page_child in page.children() {
                    if page_child.is_element()
                        && !matches!(page_child.tag_name().name(), "notes" | "annotation")
                        && !repeats_slide_name(page_child, slide_name, budget)?
                    {
                        process_page_object(
                            page_child,
                            0,
                            &mut nesting_truncated,
                            &mut builder,
                            &style_map,
                            &list_style_map,
                            &image_data,
                            &formula_data,
                            &read_objects,
                            budget,
                            &empty_changes,
                            &mut revisions,
                            include_comments,
                        )?;
                    }
                }

                // After the slide's content, so the reference does not attach to the slide before. ~keep
                for annotation in page
                    .children()
                    .filter(|child| include_comments && child.tag_name().name() == "annotation")
                {
                    budget.step()?;
                    // The ODT walker numbers the comments of each text box from 1 under "cmt". ~keep
                    if let Some((marker, key)) =
                        push_odt_comment(annotation, &mut builder, &mut comment_counter, "cmt-slide", budget)?
                    {
                        builder.push_footnote_ref(&marker, &key, None);
                    }
                }

                // Speaker notes (`presentation:notes`, #95): not visited by the
                // loop above, and marked so they stay distinguishable from
                // what is shown on the slide.
                if let Some(notes) = page.children().find(|n| n.tag_name().name() == "notes") {
                    let paragraphs = odp_text_paragraphs(notes, budget)?;
                    push_marked_paragraphs(&mut builder, &paragraphs, "speaker-notes", Some(slide_number));
                }
            }

            push_declarations(presentation, &mut builder, budget)?;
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

    extract_odp_master_page_text(package, &mut builder, budget)?;

    let mut doc = builder.build();
    doc.processing_warnings.extend(object_warnings);
    Ok(doc)
}

/// Whether `node` is a title frame that holds only the text of the slide's name, which is already the
/// slide's heading. Converted presentations name each slide after its title. ~keep
fn repeats_slide_name(
    node: roxmltree::Node,
    slide_name: Option<&str>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<bool> {
    let is_title = node
        .attribute((PRESENTATION_NS, "class"))
        .is_some_and(|class| class == "title");
    let holds_more_than_text = || {
        node.descendants().any(|child| {
            matches!(
                child.tag_name().name(),
                "image" | "title" | "desc" | "a" | "annotation" | "note"
            )
        })
    };
    if !is_title || holds_more_than_text() {
        return Ok(false);
    }
    let Some(name) = slide_name else {
        return Ok(false);
    };
    // This is a lookahead, not emitted text. Keep its expansion bounded by the
    // remaining limits without charging the same content again on emission.
    let mut preview = budget.clone();
    let paragraphs = odp_text_paragraphs(node, &mut preview)?;
    let title = paragraphs.iter().flat_map(|(_, text)| text.split_whitespace());
    Ok(name.split_whitespace().next().is_some() && title.eq(name.split_whitespace()))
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
    style_map: &AHashMap<String, OdtStyleProps>,
    list_style_map: &AHashMap<String, bool>,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    read_objects: &HashSet<String>,
    budget: &mut SecurityBudget,
    empty_changes: &AHashMap<String, crate::extractors::odt::OdtChangeRegion>,
    revisions: &mut Vec<crate::types::revisions::DocumentRevision>,
    include_comments: bool,
) -> crate::error::Result<()> {
    // `draw:a` links the shapes and frames it wraps, which have no inline text to annotate. ~keep
    if node.tag_name().name() == "a" {
        let label: Vec<String> = odp_text_paragraphs(node, budget)?
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        budget.account_text(label.len().saturating_sub(1))?;
        let label = (!label.is_empty()).then(|| label.join("\n"));
        if let Some(uri) = odf_link_uri(node, label) {
            builder.push_uri(uri);
        }
    }

    match node.tag_name().name() {
        "frame" | "g" | "a" | "control" | "scene" if depth >= MAX_DRAWING_NESTING => {
            let text = descendant_text(node, budget)?.unwrap_or_default();
            let text = text.trim();
            if !text.is_empty() {
                builder.push_paragraph(text, Vec::new(), None, None);
            }
            *nesting_truncated = true;
        }
        "frame" | "g" | "a" | "control" | "scene" => {
            // A frame writes its title and description after its content, the other objects before it. ~keep
            let is_frame = node.tag_name().name() == "frame";
            if !is_frame {
                push_alt_text(node, builder, budget)?;
            }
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
                    read_objects,
                    budget,
                    empty_changes,
                    revisions,
                    include_comments,
                )?;
            }
            // An image of the object carries its alternative text as its description. ~keep
            if is_frame && first_embedded_image(node, image_data).is_none() {
                push_alt_text(node, builder, budget)?;
            }
        }
        "text-box" | "custom-shape" | "rect" | "ellipse" | "circle" | "line" | "polygon" | "polyline" | "path"
        | "connector" | "regular-polygon" | "measure" | "caption" => {
            push_alt_text(node, builder, budget)?;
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
            let (cells, first_row_is_header) = extract_table_rows(node, budget)?;
            if !cells.is_empty() {
                let columns = first_row_is_header.then(|| cells[0].clone());
                builder.push_table_from_cells_with_header(&cells, first_row_is_header, columns, None, None);
            }
        }
        "image" => {
            let description = node
                .parent()
                .filter(|parent| first_embedded_image(*parent, image_data) == Some(node))
                .map(|parent| alt_texts(parent).join(" - "))
                .filter(|description| !description.is_empty());
            if let Some(description) = &description {
                budget.account_text(description.len())?;
            }
            push_frame_image(node, image_data, description, builder);
            if holds_the_object_text(node, budget)? {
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
            } else if node.tag_name().name() == "object-ole"
                && href
                    .and_then(crate::extractors::odt::embedded_ole::package_path)
                    .is_some_and(|path| read_objects.contains(&path))
            {
                // The verified member is extracted as a child after parsing.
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

/// The distinct `svg:title` and `svg:desc` texts of a drawing object.
fn alt_texts<'a>(node: roxmltree::Node<'a, '_>) -> Vec<&'a str> {
    let mut texts: Vec<&str> = Vec::new();
    for child in node.children() {
        if matches!(child.tag_name().name(), "title" | "desc")
            && let Some(text) = child.text().map(str::trim)
            && !text.is_empty()
            && !texts.contains(&text)
        {
            texts.push(text);
        }
    }
    texts
}

/// Push the alternative text of a drawing object that no image carries.
fn push_alt_text(
    node: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> crate::error::Result<()> {
    for text in alt_texts(node) {
        budget.account_text(text.len())?;
        let index = builder.push_paragraph(text, Vec::new(), None, None);
        builder.merge_attribute(index, ROLE_ATTRIBUTE, "alt-text");
    }
    Ok(())
}

/// The href of a `draw:image`.
fn image_href<'a>(node: roxmltree::Node<'a, '_>) -> Option<&'a str> {
    node.attribute((XLINK_NS, "href"))
        .or_else(|| node.attribute("xlink:href"))
}

/// The first `draw:image` child of `node` that the package holds the picture of.
fn first_embedded_image<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    image_data: &AHashMap<String, (Bytes, String)>,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children().find(|child| {
        child.tag_name().name() == "image" && image_href(*child).is_some_and(|href| image_data.contains_key(href))
    })
}

/// Whether the paragraphs inside a `draw:image` are to be read. The children of a frame are representations
/// of one object, so a text box or table beside the image already holds its text, and of several images only
/// the first with text is read.
fn holds_the_object_text(image: roxmltree::Node, budget: &mut SecurityBudget) -> crate::error::Result<bool> {
    let Some(parent) = image.parent() else { return Ok(true) };
    if parent
        .children()
        .any(|child| matches!(child.tag_name().name(), "text-box" | "table"))
    {
        return Ok(false);
    }
    for child in parent.children().filter(|child| child.tag_name().name() == "image") {
        // Only non-whitespace text survives the previous trimmed-text check.
        // Skip the same non-document subtrees without materializing a string.
        let mut pending = vec![child];
        let mut has_text = false;
        while let Some(node) = pending.pop() {
            budget.step()?;
            let name = node.tag_name().name();
            if name == "annotation" || crate::extraction::odf::is_odf_dropped_field(name) {
                continue;
            }
            if node.is_text() && node.text().is_some_and(|text| !text.trim().is_empty()) {
                has_text = true;
                break;
            }
            pending.extend(node.children().rev());
        }
        if has_text {
            return Ok(child == image);
        }
    }
    Ok(false)
}

/// Push the header, footer and fixed date texts the slides of a presentation refer to by name.
fn push_declarations(
    presentation: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> crate::error::Result<()> {
    for declaration in presentation.children() {
        let (role, layer) = match declaration.tag_name().name() {
            "header-decl" => ("header", ContentLayer::Header),
            "footer-decl" => ("footer", ContentLayer::Footer),
            "date-time-decl" => ("date-time", ContentLayer::Body),
            _ => continue,
        };
        let Some(text) = declaration.text().map(str::trim).filter(|text| !text.is_empty()) else {
            continue;
        };
        budget.account_text(text.len())?;
        push_marked_paragraphs(builder, &[(layer, text.to_string())], role, None);
    }
    Ok(())
}

/// The text of each outermost paragraph and heading under `node`, and the alternative text of its objects, in
/// document order, whatever holds it: a text box, a list, a table or a shape. Each comes with the content layer
/// of the header or footer placeholder that holds it. A comment's body is not document text.
fn odp_text_paragraphs(
    node: roxmltree::Node,
    budget: &mut SecurityBudget,
) -> crate::error::Result<Vec<(ContentLayer, String)>> {
    let mut paragraphs = Vec::new();
    let mut pending = vec![(node, ContentLayer::Body)];
    while let Some((node, layer)) = pending.pop() {
        budget.step()?;
        let layer = match node.attribute((PRESENTATION_NS, "class")) {
            Some("header") => ContentLayer::Header,
            Some("footer") => ContentLayer::Footer,
            _ => layer,
        };
        match node.tag_name().name() {
            "annotation" | "title" | "desc" => {}
            "p" | "h" => {
                if let Some(text) = extract_node_text(node, budget)? {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        paragraphs.push((layer, trimmed.to_string()));
                    }
                }
            }
            _ => {
                for text in alt_texts(node) {
                    budget.account_text(text.len())?;
                    paragraphs.push((layer, text.to_string()));
                }
                pending.extend(node.children().rev().map(|child| (child, layer)));
            }
        }
    }
    Ok(paragraphs)
}

/// Push text that is not part of a slide's own text as paragraphs marked with their `role`.
fn push_marked_paragraphs(
    builder: &mut InternalDocumentBuilder,
    paragraphs: &[(ContentLayer, String)],
    role: &str,
    page: Option<u32>,
) {
    for (layer, paragraph) in paragraphs {
        let index = builder.push_paragraph(paragraph, Vec::new(), page, None);
        builder.merge_attribute(index, ROLE_ATTRIBUTE, role);
        builder.set_layer(index, *layer);
    }
}

/// Extract any static text from `styles.xml`'s `style:master-page` elements
/// (#116) — slide masters commonly carry footer/placeholder text applied to
/// every slide that uses them, which was previously never visited by this
/// extractor.
fn extract_odp_master_page_text<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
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
        let paragraphs = odp_text_paragraphs(master_page, budget)?;
        push_marked_paragraphs(builder, &paragraphs, "master-page", None);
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
    description: Option<String>,
    builder: &mut InternalDocumentBuilder,
) {
    let Some(href) = image_href(image_node) else {
        return;
    };
    let Some((data, format)) = image_data.get(href).cloned() else {
        return;
    };

    let image = ExtractedImage {
        data,
        format: Cow::Owned(format),
        source_path: Some(href.to_string()),
        image_kind: None,
        kind_confidence: None,
        description: description.clone(),
        ..Default::default()
    };
    let idx = builder.push_image(description.as_deref(), image, None, None);
    let mut attrs = AHashMap::with_capacity(1);
    attrs.insert("src".to_string(), href.to_string());
    builder.set_attributes(idx, attrs);
}

#[cfg(test)]
fn extract_odp_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    extract_odp_with_objects_sync(content, mime_type, config).map(|(doc, _)| doc)
}

fn extract_odp_with_objects_sync(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<(InternalDocument, super::odt::EmbeddedOdfObjects)> {
    tracing::debug!(format = "odp", size_bytes = content.len(), "extraction starting");
    let limits = config.security_limits.clone().unwrap_or_default();

    let mut package = Package::open(Cursor::new(content), &limits)?;

    let mut budget = SecurityBudget::from_config(config);
    let max_pages = config.security_limits.as_ref().and_then(|limits| limits.max_pages);
    let include_comments = config
        .content_filter
        .as_ref()
        .is_none_or(|filter| filter.include_comments);
    let mut objects = Vec::new();
    let mut doc = build_internal_document_with_objects(
        &mut package,
        &mut budget,
        max_pages,
        config.needs_image_data(),
        include_comments,
        Some((&mut objects, config)),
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

    // Without a filter everything is kept. The filter call also opts header and footer elements into
    // rendering, which skips those layers otherwise. ~keep
    let filter = config.content_filter.clone().unwrap_or_else(|| ContentFilterConfig {
        include_headers: true,
        include_footers: true,
        ..Default::default()
    });
    doc.apply_furniture_filter(&filter);

    tracing::debug!(
        element_count = doc.elements.len(),
        format = "odp",
        "extraction complete"
    );
    Ok((doc, objects))
}

async fn finish_odp_children(
    (mut doc, objects): (InternalDocument, super::odt::EmbeddedOdfObjects),
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let (children, warnings) =
        crate::extraction::ooxml_embedded::extract_read_ole_objects(objects, "odp", config).await;
    if !children.is_empty() {
        doc.children = Some(children);
    }
    doc.processing_warnings.extend(warnings);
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
        let parsed = crate::core::runtime::offload_cpu(
            content.len(),
            || {
                crate::core::io::note_payload_copy(content.len());
                let content = content.to_vec();
                let mime_type = mime_type.to_owned();
                let config = config.clone();
                move || extract_odp_with_objects_sync(&content, &mime_type, &config)
            },
            || extract_odp_with_objects_sync(content, mime_type, config),
        )
        .await?;
        finish_odp_children(parsed, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let parsed = crate::core::runtime::offload_cpu(
            content.len(),
            || {
                let content = content.clone();
                let mime_type = mime_type.to_owned();
                let config = config.clone();
                move || extract_odp_with_objects_sync(&content, &mime_type, &config)
            },
            || extract_odp_with_objects_sync(&content, mime_type, config),
        )
        .await?;
        finish_odp_children(parsed, config).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let path = path.to_path_buf();
        let mime_type = mime_type.to_owned();
        let config_owned = config.clone();
        let span = tracing::Span::current();
        let parsed = tokio::task::spawn_blocking(move || {
            let _guard = span.entered();
            let content = crate::core::io::open_file_bytes(&path)?;
            extract_odp_with_objects_sync(&content, &mime_type, &config_owned)
        })
        .await
        .map_err(crate::core::runtime::join_error)??;
        finish_odp_children(parsed, config).await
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
        odp_bytes_with_objects(body_inner, &[])
    }

    fn odp_bytes_with_objects(body_inner: &str, objects: &[(&str, &[u8])]) -> Vec<u8> {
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
            for (name, data) in objects {
                zip.start_file(*name, deflated).unwrap();
                zip.write_all(data).unwrap();
            }
            zip.finish().unwrap();
        }
        buf
    }

    #[tokio::test]
    async fn odp_extracts_referenced_ole_children_with_container_limits() {
        fn ole_package(payload: &[u8]) -> Vec<u8> {
            let mut compound = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
            compound.create_stream("Package").unwrap().write_all(payload).unwrap();
            compound.into_inner().into_inner()
        }

        let slide = |text| {
            odp_bytes(&format!(
                "<draw:page><draw:frame><draw:text-box><text:p>{text}</text:p></draw:text-box></draw:frame></draw:page>"
            ))
        };
        let first = ole_package(&slide("First child"));
        let second = ole_package(&slide("Second child"));
        let body = r#"<draw:page>
            <draw:frame><draw:text-box><text:p>Parent slide</text:p></draw:text-box></draw:frame>
            <draw:frame xmlns:xlink="http://www.w3.org/1999/xlink">
                <draw:object-ole xlink:href="./Object%202"/>
                <draw:object-ole xlink:href="Object 1"/>
                <draw:object-ole xlink:href="Object 2"/>
                <draw:object-ole xlink:href="../outside"/>
                <draw:object-ole xlink:href="https://example.test/object"/>
            </draw:frame>
        </draw:page>"#;
        let bytes = odp_bytes_with_objects(body, &[("Object 1", &first), ("Object 2", &second)]);
        let config = ExtractionConfig {
            max_archive_depth: 1,
            use_cache: false,
            ..Default::default()
        };
        let document = OdpExtractor.extract_content(&bytes, ODP_MIME, &config).await.unwrap();
        let children = document.children.as_ref().expect("embedded children");
        assert_eq!(children.len(), 2);
        assert_eq!(children[0].path, "Object 2");
        assert_eq!(children[1].path, "Object 1");
        assert_eq!(children[0].mime_type, ODP_MIME);
        assert!(children[0].result.content.contains("Second child"));
        assert!(children[1].result.content.contains("First child"));
        assert!(!document.processing_warnings.iter().any(|warning| {
            warning.source == "odp" && (warning.message.contains("Object 1") || warning.message.contains("Object 2"))
        }));
        assert!(
            document
                .processing_warnings
                .iter()
                .any(|warning| { warning.source == "odp" && warning.message.contains("../outside") })
        );

        for limited in [
            ExtractionConfig {
                max_archive_depth: 0,
                ..config.clone()
            },
            ExtractionConfig {
                max_embedded_file_bytes: Some(8),
                ..config
            },
        ] {
            let document = OdpExtractor.extract_content(&bytes, ODP_MIME, &limited).await.unwrap();
            assert!(document.children.is_none());
            assert!(
                document
                    .elements
                    .iter()
                    .any(|element| element.text.contains("Parent slide"))
            );
        }
    }

    #[test]
    fn nested_table_repeats_are_bounded_and_trim_blank_padding() {
        let bytes = odp_bytes(
            r#"<draw:page draw:name="One">
              <table:table><table:table-row><table:table-cell table:number-columns-repeated="2">
                <table:table><table:table-row table:number-rows-repeated="2">
                  <table:table-cell table:number-columns-repeated="2"><text:p>x</text:p></table:table-cell>
                  <table:table-cell table:number-columns-repeated="16000"/>
                </table:table-row></table:table>
              </table:table-cell></table:table-row></table:table>
            </draw:page>"#,
        );
        let extract = |limits: &crate::security::SecurityLimits| {
            let mut package = Package::open(Cursor::new(bytes.as_slice()), &Default::default()).expect("package");
            build_internal_document(
                &mut package,
                &mut SecurityBudget::from_limits(limits),
                None,
                false,
                true,
            )
        };
        let doc = extract(&Default::default()).expect("bounded nested table");
        assert_eq!(doc.tables[0].cells[0][0], "x | x\nx | x");
        assert_eq!(doc.tables[0].cells[0][1], "x | x\nx | x");
        for limits in [
            crate::security::SecurityLimits {
                max_table_cells: 4,
                ..Default::default()
            },
            crate::security::SecurityLimits {
                max_table_cells: 9,
                ..Default::default()
            },
            crate::security::SecurityLimits {
                max_content_size: 2,
                ..Default::default()
            },
        ] {
            assert!(matches!(extract(&limits), Err(crate::XbergError::Security { .. })));
        }
        let token = crate::cancellation::CancellationToken::new();
        token.cancel();
        let mut package = Package::open(Cursor::new(bytes.as_slice()), &Default::default()).expect("package");
        let mut budget = SecurityBudget::from_limits(&Default::default()).with_cancel(Some(&token));
        assert!(matches!(
            build_internal_document(&mut package, &mut budget, None, false, true),
            Err(crate::XbergError::Cancelled)
        ));
    }

    #[test]
    fn a_content_part_over_the_configured_limit_is_a_security_error() {
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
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
                    .filter(|element| element.kind == ElementKind::Paragraph)
                    .map(|element| element.text.as_str())
                    .collect();
                assert_eq!(notes, ["deep"]);
            })
            .expect("spawn")
            .join()
            .expect("parsing returns");
    }

    #[test]
    fn should_read_shapes_placed_directly_on_a_slide() {
        let bytes = odp_bytes(
            r#"<draw:page draw:name="One"><draw:custom-shape><text:p>custom</text:p></draw:custom-shape><draw:rect><text:p>rect</text:p></draw:rect><draw:connector><text:p>connector</text:p></draw:connector><draw:a><draw:frame><draw:text-box><text:p>linked</text:p></draw:text-box></draw:frame></draw:a></draw:page>"#,
        );

        let document = extract_odp_sync(&bytes, ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let paragraphs: Vec<&str> = document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Paragraph)
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(paragraphs, ["custom", "rect", "connector", "linked"]);
    }

    #[test]
    fn should_keep_notes_text_as_marked_paragraphs() {
        let body = r#"<draw:page draw:name="One"><presentation:notes xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"><draw:frame><draw:text-box><text:p># of users</text:p><text:p>second</text:p></draw:text-box></draw:frame></presentation:notes></draw:page>"#;

        let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let notes: Vec<(ElementKind, &str, Option<&str>)> = document
            .elements
            .iter()
            .filter(|element| !element.text.is_empty() && !matches!(element.kind, ElementKind::Slide { .. }))
            .map(|element| {
                let role = element.attributes.as_ref().and_then(|a| a.get(ROLE_ATTRIBUTE));
                (element.kind, element.text.as_str(), role.map(String::as_str))
            })
            .collect();
        assert_eq!(
            notes,
            [
                (ElementKind::Paragraph, "# of users", Some("speaker-notes")),
                (ElementKind::Paragraph, "second", Some("speaker-notes")),
            ]
        );
    }

    #[test]
    fn should_keep_notes_written_as_lists_or_shapes() {
        let body = r#"<draw:page draw:name="One"><presentation:notes xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"><draw:frame><draw:text-box><text:list><text:list-item><text:p>first</text:p><text:list><text:list-item><text:p>nested</text:p></text:list-item></text:list></text:list-item></text:list></draw:text-box></draw:frame><draw:custom-shape><text:p>shape</text:p></draw:custom-shape></presentation:notes></draw:page>"#;

        let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let notes: Vec<&str> = document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Paragraph)
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(notes, ["first", "nested", "shape"]);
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

    fn paragraphs_with_roles(body: &str) -> Vec<(String, Option<String>)> {
        let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &ExtractionConfig::default()).expect("extracts");
        document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Paragraph)
            .map(|element| {
                let role = element.attributes.as_ref().and_then(|a| a.get(ROLE_ATTRIBUTE));
                (element.text.clone(), role.cloned())
            })
            .collect()
    }

    fn owned(expected: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        expected
            .iter()
            .map(|(text, role)| (text.to_string(), role.map(str::to_string)))
            .collect()
    }

    /// GH#5137: LibreOffice writes a plain PPTX shape as `draw:custom-shape` with `text:p` directly inside.
    #[test]
    fn should_read_the_custom_shapes_libreoffice_makes_from_pptx_shapes() {
        let body = r#"<draw:page draw:name="page1"><draw:custom-shape><text:p text:style-name="P1"><text:span text:style-name="T1">Launch Plan</text:span></text:p><draw:enhanced-geometry draw:type="rect"/></draw:custom-shape><draw:custom-shape><text:p><text:span>The narwhal milestone ships in spring.</text:span></text:p><draw:enhanced-geometry draw:type="rect"/></draw:custom-shape></draw:page>"#;

        assert_eq!(
            paragraphs_with_roles(body),
            owned(&[("Launch Plan", None), ("The narwhal milestone ships in spring.", None)])
        );
    }

    #[test]
    fn a_title_frame_that_repeats_the_slide_name_should_be_written_once() {
        let title = |name: &str, content: &str| {
            format!(
                r#"<draw:page xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" draw:name="{name}"><draw:frame presentation:class="title">{content}</draw:frame><draw:rect><text:p>A Look</text:p></draw:rect></draw:page>"#
            )
        };
        let list = "<draw:text-box><text:list><text:list-header><text:p>A  Look</text:p></text:list-header></text:list></draw:text-box>";

        assert_eq!(
            paragraphs_with_roles(&title("A Look", list)),
            owned(&[("A Look", None)])
        );
        assert_eq!(
            paragraphs_with_roles(&title("page1", list)).len(),
            2,
            "a slide name that is not the title replaces no text"
        );
        let described = format!("{list}<svg:desc>chart description</svg:desc>");
        let kept = paragraphs_with_roles(&title("A Look", &described));
        assert!(
            kept.contains(&("chart description".to_string(), Some("alt-text".to_string()))),
            "{kept:?}"
        );
    }

    #[test]
    fn should_read_every_shape_kind_in_document_order() {
        let kinds = [
            "custom-shape",
            "rect",
            "ellipse",
            "circle",
            "line",
            "polyline",
            "polygon",
            "path",
            "connector",
            "caption",
            "measure",
            "regular-polygon",
        ];
        let shapes: String = kinds
            .iter()
            .map(|kind| format!("<draw:g><draw:a><draw:{kind}><text:p>{kind}</text:p></draw:{kind}></draw:a></draw:g>"))
            .collect();

        let paragraphs = paragraphs_with_roles(&format!(r#"<draw:page draw:name="One">{shapes}</draw:page>"#));

        assert_eq!(paragraphs, owned(&kinds.map(|kind| (kind, None))));
    }

    #[test]
    fn should_keep_the_alternative_text_of_objects_without_a_picture() {
        let body = r#"<draw:page xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" draw:name="One"><draw:g><svg:title>group title</svg:title><draw:custom-shape><svg:title>shape title</svg:title><svg:desc>shape description</svg:desc><text:p>shape text</text:p></draw:custom-shape></draw:g><draw:frame><draw:text-box><text:p>box text</text:p></draw:text-box><svg:title>same</svg:title><svg:desc>same</svg:desc></draw:frame><draw:control><svg:desc>control description</svg:desc></draw:control></draw:page>"#;

        assert_eq!(
            paragraphs_with_roles(body),
            owned(&[
                ("group title", Some("alt-text")),
                ("shape title", Some("alt-text")),
                ("shape description", Some("alt-text")),
                ("shape text", None),
                ("box text", None),
                ("same", Some("alt-text")),
                ("control description", Some("alt-text")),
            ])
        );
    }

    #[test]
    fn should_describe_a_picture_with_its_alternative_text_once() {
        let content_xml = r#"<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
    xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
    xmlns:xlink="http://www.w3.org/1999/xlink">
  <office:body><office:presentation><draw:page draw:name="One"><draw:frame><draw:image xlink:href="Pictures/photo.svg"><text:p>on the picture</text:p></draw:image><draw:image xlink:href="Pictures/photo.png"><text:p>on the picture</text:p></draw:image><svg:title>A title</svg:title><svg:desc>A description</svg:desc></draw:frame></draw:page></office:presentation></office:body>
</office:document-content>"#;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in [
            ("content.xml", content_xml),
            ("Pictures/photo.svg", "<svg/>"),
            ("Pictures/photo.png", "picture"),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .expect("part");
            zip.write_all(contents.as_bytes()).expect("part bytes");
        }
        let bytes = zip.finish().expect("archive").into_inner();

        let document = extract_odp_sync(&bytes, ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let descriptions: Vec<Option<&str>> = document
            .images
            .iter()
            .map(|image| image.description.as_deref())
            .collect();
        assert_eq!(descriptions, [Some("A title - A description"), None]);
        let paragraphs: Vec<&str> = document
            .elements
            .iter()
            .filter(|element| element.kind == ElementKind::Paragraph)
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(paragraphs, ["on the picture"]);
    }

    #[test]
    fn should_not_repeat_a_table_from_its_preview_picture() {
        let body = r#"<draw:page draw:name="One"><draw:frame><table:table><table:table-row><table:table-cell><text:p>cell</text:p></table:table-cell></table:table-row></table:table><draw:image><text:p>cell</text:p></draw:image></draw:frame></draw:page>"#;

        let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let tables: Vec<&Vec<Vec<String>>> = document.tables.iter().map(|table| &table.cells).collect();
        assert_eq!(tables, [&vec![vec!["cell".to_string()]]]);
        assert_eq!(paragraphs_with_roles(body), owned(&[]));
    }

    #[test]
    fn should_write_each_header_and_footer_declaration_once_after_the_slides() {
        let namespace = r#"xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;
        let body = format!(
            r#"<presentation:header-decl {namespace} presentation:name="hdr1">Header words</presentation:header-decl><presentation:footer-decl {namespace} presentation:name="ftr1">Footer words</presentation:footer-decl><presentation:date-time-decl {namespace} presentation:name="dtd1" presentation:source="current-date"/><draw:page draw:name="One"><draw:rect><text:p>one</text:p></draw:rect></draw:page><draw:page draw:name="Two"><draw:rect><text:p>two</text:p></draw:rect></draw:page>"#
        );

        assert_eq!(
            paragraphs_with_roles(&body),
            owned(&[
                ("one", None),
                ("two", None),
                ("Header words", Some("header")),
                ("Footer words", Some("footer")),
            ])
        );
    }

    #[test]
    fn should_write_a_comment_on_a_slide_after_its_content_unless_comments_are_excluded() {
        let body = r#"<draw:page xmlns:officeooo="http://openoffice.org/2009/office" xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/" draw:name="One"><officeooo:annotation><dc:creator>Ann</dc:creator><dc:date>2024-01-15T10:30:00</dc:date><text:p>first note</text:p></officeooo:annotation><office:annotation><text:p>second note</text:p></office:annotation><draw:rect><text:p>shape</text:p></draw:rect></draw:page>"#;

        for (include_comments, expected) in [
            (
                None,
                &[
                    (ElementKind::Paragraph, "shape"),
                    (ElementKind::FootnoteDefinition, "first note"),
                    (ElementKind::FootnoteRef, "Ann"),
                    (ElementKind::FootnoteDefinition, "second note"),
                    (ElementKind::FootnoteRef, "comment 2"),
                ][..],
            ),
            (Some(false), &[(ElementKind::Paragraph, "shape")][..]),
        ] {
            let config = ExtractionConfig {
                content_filter: include_comments.map(|include_comments| ContentFilterConfig {
                    include_comments,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &config).expect("extracts");

            let elements: Vec<(ElementKind, &str)> = document
                .elements
                .iter()
                .filter(|element| !matches!(element.kind, ElementKind::Slide { .. }))
                .map(|element| (element.kind, element.text.as_str()))
                .collect();
            assert_eq!(elements, expected, "include_comments={include_comments:?}");
        }
    }

    #[test]
    fn should_record_the_targets_of_linked_shapes_and_frames() {
        let body = r##"<draw:page xmlns:xlink="http://www.w3.org/1999/xlink" draw:name="One"><draw:a xlink:href="https://example.com/shape"><draw:rect><text:p>linked shape</text:p></draw:rect></draw:a><draw:g><draw:a xlink:href="#Two"><draw:frame/></draw:a></draw:g></draw:page>"##;

        let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let uris: Vec<(&str, Option<&str>, crate::types::uri::UriKind)> = document
            .uris
            .iter()
            .map(|uri| (uri.url.as_str(), uri.label.as_deref(), uri.kind))
            .collect();
        assert_eq!(
            uris,
            [
                (
                    "https://example.com/shape",
                    Some("linked shape"),
                    crate::types::uri::UriKind::Hyperlink
                ),
                ("#Two", None, crate::types::uri::UriKind::Anchor),
            ]
        );
    }

    #[test]
    fn should_keep_the_alternative_text_of_objects_in_notes() {
        let body = r#"<draw:page xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" draw:name="One"><presentation:notes><draw:frame><draw:image/><svg:title>chart title</svg:title><svg:desc>chart description</svg:desc></draw:frame><draw:custom-shape><svg:title>same</svg:title><svg:desc>same</svg:desc><text:p>shape text</text:p></draw:custom-shape></presentation:notes></draw:page>"#;

        assert_eq!(
            paragraphs_with_roles(body),
            owned(&[
                ("chart title", Some("speaker-notes")),
                ("chart description", Some("speaker-notes")),
                ("same", Some("speaker-notes")),
                ("shape text", Some("speaker-notes")),
            ])
        );
    }

    /// A deck with header, footer and date declarations, and a master page with its placeholders.
    fn odp_with_headers_and_footers() -> Vec<u8> {
        let namespaces = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0""#;
        let content = format!(
            r#"<office:document-content {namespaces}><office:body><office:presentation><presentation:header-decl presentation:name="h">declared header</presentation:header-decl><presentation:footer-decl presentation:name="f">declared footer</presentation:footer-decl><presentation:date-time-decl presentation:name="d">declared date</presentation:date-time-decl><draw:page draw:name="One"><draw:rect><text:p>slide text</text:p></draw:rect></draw:page></office:presentation></office:body></office:document-content>"#
        );
        let frame = |class: &str, text: &str| {
            format!(
                r#"<draw:frame presentation:class="{class}"><draw:text-box><text:p>{text}</text:p></draw:text-box></draw:frame>"#
            )
        };
        let styles = format!(
            r#"<office:document-styles {namespaces}><office:master-styles><style:master-page style:name="M">{}{}{}<draw:frame presentation:class="footer"><draw:image/><svg:title>footer logo</svg:title></draw:frame></style:master-page></office:master-styles></office:document-styles>"#,
            frame("title", "master title"),
            frame("header", "master header"),
            frame("footer", "master footer"),
        );
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in [("content.xml", content), ("styles.xml", styles)] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .expect("part");
            zip.write_all(contents.as_bytes()).expect("part bytes");
        }
        zip.finish().expect("archive").into_inner()
    }

    #[test]
    fn should_remove_headers_and_footers_only_when_the_filter_excludes_them() {
        let bytes = odp_with_headers_and_footers();
        let filter = |include_headers, include_footers| {
            Some(ContentFilterConfig {
                include_headers,
                include_footers,
                ..Default::default()
            })
        };
        let all = "One\n\nslide text\n\ndeclared header\n\ndeclared footer\n\ndeclared date\n\nmaster title\n\n\
                   master header\n\nmaster footer\n\nfooter logo";

        for (content_filter, expected) in [
            (None, all),
            (filter(true, true), all),
            (
                filter(false, true),
                "One\n\nslide text\n\ndeclared footer\n\ndeclared date\n\nmaster title\n\nmaster footer\n\nfooter logo",
            ),
            (
                filter(true, false),
                "One\n\nslide text\n\ndeclared header\n\ndeclared date\n\nmaster title\n\nmaster header",
            ),
        ] {
            let config = ExtractionConfig {
                content_filter,
                ..Default::default()
            };
            let document = extract_odp_sync(&bytes, ODP_MIME, &config).expect("extracts");

            assert_eq!(
                crate::rendering::render_plain(&document).trim(),
                expected,
                "{:?}",
                config.content_filter
            );
        }
    }

    #[test]
    fn should_read_numbered_paragraphs_headings_and_spacing_in_a_shape() {
        let body = r#"<draw:page draw:name="One"><draw:custom-shape><text:h>heading</text:h><text:numbered-paragraph><text:p>numbered</text:p></text:numbered-paragraph><text:p>a<text:s text:c="2"/>b<text:tab/>c<text:line-break/>d</text:p></draw:custom-shape></draw:page>"#;

        let document = extract_odp_sync(&odp_bytes(body), ODP_MIME, &ExtractionConfig::default()).expect("extracts");

        let texts: Vec<&str> = document
            .elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Paragraph | ElementKind::Heading { .. }))
            .map(|element| element.text.as_str())
            .collect();
        assert_eq!(texts, ["heading", "numbered", "a  b\tc\nd"]);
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
            security_limits: Some(crate::security::SecurityLimits {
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
            security_limits: Some(crate::security::SecurityLimits {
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

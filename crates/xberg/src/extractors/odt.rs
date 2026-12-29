//! ODT (OpenDocument Text) extractor using native Rust parsing.
//!
//! Supports: OpenDocument Text (.odt)

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::core::mime::{FODS_MIME_TYPE, FODT_MIME_TYPE, ODG_MIME_TYPE, OTT_MIME_TYPE};
use crate::extraction::office_metadata;
use crate::extraction::package::{Package, optional};
use crate::extractors::frontmatter_utils::{set_created_date, set_modified_date};
use crate::extractors::security::SecurityBudget;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::ExtractedImage;
use crate::types::Metadata;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata_keys;
use crate::types::revisions::{DiffLine, DocumentRevision, RevisionAnchor, RevisionDelta, RevisionKind};
use crate::types::uri::{ExtractedUri, UriKind};
use ahash::AHashMap;
use async_trait::async_trait;
use bytes::Bytes;
use roxmltree::Document;
use std::borrow::Cow;
use std::io::Cursor;

pub(super) mod embedded_ole;

/// `ProcessingWarning::source` for every warning this extractor emits (#171).
const ODT_WARNING_SOURCE: &str = "odt";

/// High-performance ODT extractor using native Rust XML parsing.
///
/// This extractor provides:
/// - Fast text extraction via roxmltree XML parsing
/// - Comprehensive metadata extraction from meta.xml
/// - Table extraction with row and cell support
/// - Formatting preservation (bold, italic, strikeout)
/// - Support for headings, paragraphs, and special elements
#[cfg_attr(alef, alef(skip))]
pub struct OdtExtractor;

impl OdtExtractor {
    /// Create a new ODT extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for OdtExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl Plugin for OdtExtractor {
    fn name(&self) -> &str {
        "odt-extractor"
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

/// Resolved formatting properties for a text style.
#[derive(Default, Clone)]
pub(crate) struct OdtStyleProps {
    bold: bool,
    italic: bool,
    underline: bool,
    strikethrough: bool,
    color: Option<String>,
    font_size: Option<String>,
}

/// Build a map from style-name to resolved formatting properties.
///
/// Parses `<style:style>` elements from the `office:automatic-styles` section
/// of content.xml and resolves `style:text-properties` attributes.
pub(crate) fn build_style_map(root: roxmltree::Node) -> AHashMap<String, OdtStyleProps> {
    let mut styles = AHashMap::new();
    for child in root.children() {
        if child.tag_name().name() == "automatic-styles" || child.tag_name().name() == "styles" {
            for style_node in child.children() {
                if style_node.tag_name().name() == "style"
                    && let Some(name) = style_node
                        .attribute(("urn:oasis:names:tc:opendocument:xmlns:style:1.0", "name"))
                        .or_else(|| style_node.attribute("style:name"))
                {
                    let mut props = OdtStyleProps::default();
                    for prop_child in style_node.children() {
                        if prop_child.tag_name().name() == "text-properties" {
                            if let Some(fw) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
                                    "font-weight",
                                ))
                                .or_else(|| prop_child.attribute("fo:font-weight"))
                            {
                                props.bold = fw == "bold";
                            }
                            if let Some(fs) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
                                    "font-style",
                                ))
                                .or_else(|| prop_child.attribute("fo:font-style"))
                            {
                                props.italic = fs == "italic";
                            }
                            if let Some(ul) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
                                    "text-underline-style",
                                ))
                                .or_else(|| prop_child.attribute("style:text-underline-style"))
                            {
                                props.underline = ul != "none";
                            }
                            if let Some(st) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:style:1.0",
                                    "text-line-through-style",
                                ))
                                .or_else(|| prop_child.attribute("style:text-line-through-style"))
                            {
                                props.strikethrough = st != "none";
                            }
                            if let Some(color) = prop_child
                                .attribute(("urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0", "color"))
                                .or_else(|| prop_child.attribute("fo:color"))
                                && color != "#000000"
                            {
                                props.color = Some(color.to_string());
                            }
                            if let Some(size) = prop_child
                                .attribute((
                                    "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0",
                                    "font-size",
                                ))
                                .or_else(|| prop_child.attribute("fo:font-size"))
                            {
                                props.font_size = Some(size.to_string());
                            }
                        }
                    }
                    styles.insert(name.to_string(), props);
                }
            }
        }
    }
    styles
}

/// Build a map from `text:list-style` name to whether that style is ordered
/// (numbered) or unordered (bulleted).
///
/// A list style is ordered if any of its level definitions is a
/// `text:list-level-style-number`; a style containing only
/// `text:list-level-style-bullet` levels is unordered. Scans
/// `office:automatic-styles` and `office:styles`, mirroring
/// [`build_style_map`], since a list style directly applied to a `text:list`
/// commonly lives in content.xml's automatic-styles while a shared/named one
/// lives in styles.xml's `office:styles` (#104: previously every ODT list was
/// hardcoded unordered regardless of its actual style).
pub(crate) fn build_list_style_map(root: roxmltree::Node) -> AHashMap<String, bool> {
    let mut styles = AHashMap::new();
    for child in root.children() {
        if child.tag_name().name() == "automatic-styles" || child.tag_name().name() == "styles" {
            for style_node in child.children() {
                if style_node.tag_name().name() == "list-style"
                    && let Some(name) = style_node
                        .attribute(("urn:oasis:names:tc:opendocument:xmlns:style:1.0", "name"))
                        .or_else(|| style_node.attribute("style:name"))
                {
                    let ordered = style_node
                        .children()
                        .any(|level| level.tag_name().name() == "list-level-style-number");
                    styles.insert(name.to_string(), ordered);
                }
            }
        }
    }
    styles
}

/// Parsed metadata for a single `<text:changed-region>` from `<text:tracked-changes>`.
pub(crate) struct OdtChangeRegion {
    author: Option<String>,
    timestamp: Option<String>,
    kind: RevisionKind,
    /// Text content for insertion/deletion regions; empty for format changes.
    content_text: String,
}

/// Parse every `<text:changed-region>` element inside a `<text:tracked-changes>`
/// node and return a map from `text:id` → `OdtChangeRegion`.
///
/// The function looks for `<text:tracked-changes>` as a direct child of `text_node`
/// (the `<office:text>` element). If no tracked-changes element is present the map
/// is empty.
fn parse_odt_tracked_changes(text_node: roxmltree::Node) -> AHashMap<String, OdtChangeRegion> {
    let mut map = AHashMap::new();

    let tracked_changes = text_node.children().find(|n| n.tag_name().name() == "tracked-changes");
    let Some(tc) = tracked_changes else {
        return map;
    };

    for region in tc.children() {
        if region.tag_name().name() != "changed-region" {
            continue;
        }

        let id = region
            .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "id"))
            .or_else(|| region.attribute("text:id"));
        let Some(id) = id else { continue };

        let mut kind = RevisionKind::FormatChange;
        let mut content_text = String::new();
        let mut author: Option<String> = None;
        let mut timestamp: Option<String> = None;

        for child in region.children() {
            match child.tag_name().name() {
                "change-info" => {
                    for info_child in child.children() {
                        match info_child.tag_name().name() {
                            "creator" => {
                                if let Some(t) = info_child.text() {
                                    let trimmed = t.trim();
                                    if !trimmed.is_empty() {
                                        author = Some(trimmed.to_string());
                                    }
                                }
                            }
                            "date" => {
                                if let Some(t) = info_child.text() {
                                    let trimmed = t.trim();
                                    if !trimmed.is_empty() {
                                        timestamp = Some(trimmed.to_string());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "insertion" => {
                    kind = RevisionKind::Insertion;
                    content_text = collect_region_text(child);
                }
                "deletion" => {
                    kind = RevisionKind::Deletion;
                    content_text = collect_region_text(child);
                }
                "format-change" => {
                    kind = RevisionKind::FormatChange;
                }
                _ => {}
            }
        }

        map.insert(
            id.to_string(),
            OdtChangeRegion {
                author,
                timestamp,
                kind,
                content_text,
            },
        );
    }

    map
}

/// Collect all text content from the children of a changed-region variant element
/// (`<text:insertion>` or `<text:deletion>`).
fn collect_region_text(node: roxmltree::Node) -> String {
    let mut parts = Vec::new();
    for desc in node.descendants() {
        if desc.is_text() {
            let t = desc.text().unwrap_or("");
            if !t.trim().is_empty() {
                parts.push(t.to_string());
            }
        }
    }
    parts.join("")
}

/// Pre-extract all images from the ODT ZIP archive into a map keyed by href path.
///
/// Scans the archive for files under `Pictures/` (the standard ODT image directory)
/// and builds a lookup map so that image references in content.xml can be resolved
/// to binary data without re-borrowing the archive during XML walking.
///
/// Every member is read through [`Package`], so one over the configured limits fails the whole
/// extraction with a `SecurityError` instead of being cut short or dropped. The package's total
/// also bounds the images, which are all resident in the returned map at once.
///
/// With `load_data == false` no member is inflated: each non-empty `Pictures/` member is
/// recorded with empty bytes and its format from the extension, so image counts and
/// descriptions match the loaded case.
pub(crate) fn pre_extract_images<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    load_data: bool,
) -> crate::error::Result<AHashMap<String, (Bytes, String)>> {
    let mut images = AHashMap::new();
    let names: Vec<String> = package
        .archive_mut()
        .file_names()
        .filter_map(|name| name.ok())
        .filter(|name| name.starts_with("Pictures/"))
        .map(Cow::into_owned)
        .collect();

    for name in names {
        if !name.starts_with("Pictures/") {
            continue;
        }
        let ext = name.rsplit('.').next().map(|e| e.to_lowercase()).unwrap_or_default();
        let format = match ext.as_str() {
            "jpg" | "jpeg" => "jpeg",
            "png" => "png",
            "gif" => "gif",
            "webp" => "webp",
            "svg" => "svg",
            "bmp" => "bmp",
            "tiff" | "tif" => "tiff",
            _ => "png",
        };
        if !load_data {
            if package.archive_mut().by_name(&name).is_ok_and(|file| file.size() > 0) {
                images.insert(name, (Bytes::new(), format.to_string()));
            }
            continue;
        }
        if let Some(bytes) = optional(package.read_member(&name))?.flatten()
            && !bytes.is_empty()
        {
            images.insert(name, (Bytes::from(bytes), format.to_string()));
        }
    }
    Ok(images)
}

/// Pre-extract embedded formula objects (MathML) from the ODT archive.
///
/// ODT stores formulas in subdirectories like `Object 1/content.xml` containing
/// MathML markup. This function scans for those and converts them to LaTeX via
/// the shared [`crate::extraction::mathml`] converter.
///
/// Returns `Err` if the `SecurityBudget` is exhausted while converting a
/// formula (matching the OMML converter's untrusted-input handling); this
/// aborts the whole extraction rather than silently truncating a formula.
pub(crate) fn pre_extract_formulas<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<AHashMap<String, String>> {
    let mut formulas = AHashMap::new();
    let names: Vec<String> = package
        .archive_mut()
        .file_names()
        .filter_map(|name| name.ok())
        .filter(|name| name.ends_with("/content.xml") && name != "content.xml")
        .map(Cow::into_owned)
        .collect();

    for name in &names {
        if !name.ends_with("/content.xml") || name == "content.xml" {
            continue;
        }
        if let Some(xml) = optional(package.read_member_to_string(name))?.flatten()
            && xml.contains("math")
        {
            let text = crate::extraction::mathml::convert_mathml_str_to_latex(&xml, budget)?;
            if !text.is_empty() {
                let dir = name.trim_end_matches("/content.xml");
                formulas.insert(dir.to_string(), text.clone());
                formulas.insert(format!("{}/", dir), text);
            }
        }
    }

    Ok(formulas)
}

/// Extract description text from a `draw:frame` element by looking at
/// `svg:title`, `svg:desc`, and `text:p` children of the frame.
fn extract_frame_description(frame: roxmltree::Node) -> Option<String> {
    for child in frame.children() {
        let name = child.tag_name().name();
        if name == "title"
            && let Some(text) = child.text()
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    for child in frame.children() {
        let name = child.tag_name().name();
        if name == "desc"
            && let Some(text) = child.text()
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    for child in frame.children() {
        if child.tag_name().name() == "p"
            && let Some(text) = extract_node_text(child)
        {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// The trimmed LaTeX of the embedded formula object a `draw:frame` holds, if it has one. A formula
/// whose LaTeX is only whitespace is `Some("")`: it adds nothing, and its frame's replacement image
/// is not a picture.
fn frame_formula<'a>(frame: roxmltree::Node, formula_data: &'a AHashMap<String, String>) -> Option<&'a str> {
    frame
        .children()
        .filter(|child| child.tag_name().name() == "object")
        .filter_map(|object| {
            object
                .attribute(("http://www.w3.org/1999/xlink", "href"))
                .or_else(|| object.attribute("xlink:href"))
        })
        .find_map(|href| formula_data.get(href.trim_start_matches("./")))
        .map(|latex| latex.trim())
}

/// The LaTeX of a formula frame anchored as a character, which sits in its line of text.
fn inline_frame_formula<'a>(node: roxmltree::Node, formula_data: &'a AHashMap<String, String>) -> Option<&'a str> {
    let anchor = node
        .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "anchor-type"))
        .or_else(|| node.attribute("text:anchor-type"));
    if node.tag_name().name() == "frame" && anchor == Some("as-char") {
        frame_formula(node, formula_data)
    } else {
        None
    }
}

/// What a paragraph or heading holds in its own line, outside its notes, comments, text boxes and dropped fields
/// (`is_odf_dropped_field`), whose text is written elsewhere or not at all.
#[derive(Default)]
struct OwnLine<'a, 'input> {
    /// Whether the line has a character that is not whitespace, punctuation or part of an equation number.
    worded: bool,
    /// The line's other characters, kept until it is `worded`.
    marks: String,
    /// The frames outside notes, comments and dropped fields, each flagged when it sits in the line itself.
    frames: Vec<(roxmltree::Node<'a, 'input>, bool)>,
}

impl OwnLine<'_, '_> {
    fn read(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_whitespace()) {
            if self.worded {
                return;
            }
            if matches!(c, '0'..='9' | '.' | ',' | ';' | ':' | '(' | ')' | '[' | ']') {
                self.marks.push(c);
            } else {
                self.worded = true;
            }
        }
    }

    /// Whether the line has text of its own beside its frames. LibreOffice anchors a formula alone in its
    /// paragraph as a character too, and that one is a display equation, as is one beside only its number or
    /// the punctuation typed after it: a numbered equation is written
    /// `<text:tab/>{formula}<text:tab/>(<text:sequence>1</text:sequence>)`.
    fn has_text(&self) -> bool {
        let marks = self.marks.trim_matches(|c| matches!(c, '.' | ',' | ';' | ':'));
        self.worded || !(marks.is_empty() || is_equation_number(marks))
    }
}

/// Walk a paragraph or heading's line once, spending a nesting level per element level as `collect_inline_run`
/// does, so a line too deep for the budget stops here as it would there rather than being walked whole. Notes,
/// comments and dropped fields are not entered: neither walk writes them into the line.
fn walk_own_line<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    in_line: bool,
    line: &mut OwnLine<'a, 'input>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<()> {
    for child in node.children() {
        let name = child.tag_name().name();
        if child.is_text() {
            if in_line {
                line.read(child.text().unwrap_or_default());
            }
            continue;
        }
        // A text box is written as blocks of its own, so nothing in it belongs to this line. ~keep
        if matches!(name, "note" | "annotation" | "text-box") || is_odf_dropped_field(name) {
            continue;
        }
        if name == "frame" {
            // Punctuation before a formula separates it from what came before, so it is the line's own text;
            // only the punctuation after the last formula belongs to the equation. ~keep
            line.worded |= in_line && line.marks.contains([',', ';', ':']);
            line.frames.push((child, in_line));
        }
        let child_in_line = in_line && name != "frame";
        if child.children().all(|grandchild| grandchild.is_text()) {
            if child_in_line {
                for grandchild in child.children() {
                    line.read(grandchild.text().unwrap_or_default());
                }
            }
        } else {
            with_nested_budget(budget, |budget| walk_own_line(child, child_in_line, line, budget))?;
        }
    }
    Ok(())
}

fn own_line<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<OwnLine<'a, 'input>> {
    let mut line = OwnLine::default();
    walk_own_line(node, true, &mut line, budget)?;
    Ok(line)
}

/// What a paragraph or heading anchors. A text box is not entered: it is read as blocks of its own, after
/// the paragraph or heading that anchors it.
#[derive(Default)]
struct Anchored<'a, 'input> {
    frames: Vec<roxmltree::Node<'a, 'input>>,
    /// The text boxes outside notes and comments, whose own text already holds theirs.
    text_boxes: Vec<roxmltree::Node<'a, 'input>>,
    notes: Vec<roxmltree::Node<'a, 'input>>,
    annotations: Vec<roxmltree::Node<'a, 'input>>,
}

fn anchored_content<'a, 'input>(node: roxmltree::Node<'a, 'input>) -> Anchored<'a, 'input> {
    let mut anchored = Anchored::default();
    let mut pending: Vec<_> = node.children().rev().map(|child| (child, false)).collect();
    while let Some((child, mut aside)) = pending.pop() {
        match child.tag_name().name() {
            // Inside a note or comment the box is walked on, for the frames it holds. ~keep
            "text-box" if !aside => {
                anchored.text_boxes.push(child);
                continue;
            }
            "frame" => anchored.frames.push(child),
            "note" => {
                anchored.notes.push(child);
                aside = true;
            }
            "annotation" => {
                anchored.annotations.push(child);
                aside = true;
            }
            _ => {}
        }
        pending.extend(child.children().rev().map(|grandchild| (grandchild, aside)));
    }
    anchored
}

/// Whether `text` is an equation number such as `(1)`, `(2.3)` or `[4]`: digits and dots in brackets.
fn is_equation_number(text: &str) -> bool {
    let inner = text
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .or_else(|| text.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')));
    inner.is_some_and(|inner| {
        inner.starts_with(|c: char| c.is_ascii_digit()) && inner.chars().all(|c| c.is_ascii_digit() || c == '.')
    })
}

/// Process a single `draw:frame`: an embedded formula object takes priority,
/// otherwise any `draw:image` inside is resolved against the pre-extracted
/// image map (or emitted as a text placeholder when unresolvable).
///
/// Shared by the `"p"` arm (a frame nested in paragraph flow) and the
/// top-level `"frame"` arm (a page-anchored frame, #100), so both paths stay
/// in sync instead of drifting.
fn handle_odt_frame(
    frame: roxmltree::Node,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    builder: &mut InternalDocumentBuilder,
) {
    use crate::types::internal::{ElementKind, InternalElement};

    if let Some(formula_text) = frame_formula(frame, formula_data) {
        if !formula_text.is_empty() {
            builder.push_formula(formula_text, None, None);
        }
        return;
    }

    for frame_child in frame.descendants() {
        if frame_child.tag_name().name() != "image" {
            continue;
        }
        // A captioned figure nests a frame inside this one, and the inner frame
        // owns its image. Without this the caller emits the image once for the
        // outer frame and again for the inner one.
        if frame_child
            .ancestors()
            .take_while(|a| *a != frame)
            .any(|a| a.tag_name().name() == "frame")
        {
            continue;
        }
        let href = frame_child
            .attribute(("http://www.w3.org/1999/xlink", "href"))
            .or_else(|| frame_child.attribute("xlink:href"));

        let description = extract_frame_description(frame).or_else(|| {
            frame
                .attribute(("urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0", "title"))
                .or_else(|| frame.attribute("svg:title"))
                .map(|s| s.to_string())
        });

        let extracted = href.and_then(|h| image_data.get(h).map(|(data, format)| (data.clone(), format.clone())));

        if let Some((data, format)) = extracted {
            let image = ExtractedImage {
                data,
                format: Cow::Owned(format),
                image_index: 0,
                page_number: None,
                width: None,
                height: None,
                colorspace: None,
                bits_per_component: None,
                is_mask: false,
                description: description.clone(),
                ocr_result: None,
                bounding_box: None,
                source_path: href.map(str::to_owned),
                image_kind: None,
                kind_confidence: None,
                cluster_id: None,
                caption: None,
                qr_codes: Vec::new(),
            };
            let idx = builder.push_image(description.as_deref(), image, None, None);
            if let Some(h) = href {
                let mut attrs = AHashMap::with_capacity(1);
                attrs.insert("src".to_string(), h.to_string());
                builder.set_attributes(idx, attrs);
            }
        } else {
            let text_val = description.as_deref().or(href).unwrap_or("");
            let elem = InternalElement::text(ElementKind::Image { image_index: 0 }, text_val, 0);
            let idx = builder.push_element(elem);
            if let Some(h) = href {
                let mut attrs = AHashMap::with_capacity(1);
                attrs.insert("src".to_string(), h.to_string());
                builder.set_attributes(idx, attrs);
            }
            // `image_data` was pre-populated only from `Pictures/` (#171): a
            // `draw:image` referencing anything else (a linked external file, or a
            // package member outside the standard directory) has no binary to
            // attach, so the image silently degrades into a text placeholder. ~keep
            if let Some(h) = href {
                builder.add_warning(crate::core::diagnostics::warning(
                    ODT_WARNING_SOURCE,
                    format!(
                        "Image reference '{h}' could not be resolved to embedded image data (expected \
                         under Pictures/); a text placeholder was extracted instead of the image"
                    ),
                ));
            }
        }
    }
}

/// A flat ODF file (`.fodt`, `.fods`) is one XML document holding what a package splits into
/// `content.xml`, `styles.xml` and `meta.xml`, so it is read as a package with it as all three.
fn package_flat_document(content: &[u8]) -> crate::error::Result<Vec<u8>> {
    use std::io::Write;

    let failed = |error: zip::result::ZipError| {
        crate::error::XbergError::parsing(format!("Failed to read flat OpenDocument file: {error}"))
    };
    let meta = without_body(content);
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (member, data) in [
        ("content.xml", content),
        ("styles.xml", content),
        ("meta.xml", meta.as_ref()),
    ] {
        writer.start_file(member, options).map_err(failed)?;
        writer.write_all(data)?;
    }
    writer.finish().map(Cursor::into_inner).map_err(failed)
}

/// The document without `office:body`, so metadata is not read from the authors and dates of body
/// annotations. A document that does not parse is returned whole, for the content pass to report.
fn without_body(content: &[u8]) -> Cow<'_, [u8]> {
    let body = std::str::from_utf8(content)
        .ok()
        .and_then(|xml| Document::parse(xml).ok())
        .and_then(|doc| {
            doc.root_element()
                .children()
                .find(|node| node.tag_name().name() == "body")
                .map(|node| node.range())
        });
    match body {
        Some(range) => Cow::Owned([&content[..range.start], &content[range.end..]].concat()),
        None => Cow::Borrowed(content),
    }
}

/// Add the text of a drawing's shapes and frames, page by page in document order.
fn push_drawing_text(
    drawing: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    budget: &mut SecurityBudget,
) -> crate::error::Result<()> {
    for node in drawing
        .descendants()
        .filter(|node| matches!(node.tag_name().name(), "p" | "h"))
    {
        budget.step()?;
        if let Some(text) = extract_node_text(node).filter(|text| !text.trim().is_empty()) {
            budget.account_text(text.len())?;
            builder.push_paragraph(text.trim(), vec![], None, None);
        }
    }
    Ok(())
}

/// Build an `InternalDocument` from ODT content.xml.
///
/// Walks the XML tree and emits flat elements through `InternalDocumentBuilder`.
/// Captures headings, paragraphs, lists, tables, images, formulas, footnotes
/// (with inline markers), and headers/footers with appropriate content layers.
///
/// `budget` enforces hostile-input limits (iteration count, cumulative content
/// size). Any limit violation is converted into `XbergError::Security` via `?`.
#[cfg(test)]
fn build_internal_document<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
    load_image_data: bool,
    include_comments: bool,
) -> crate::error::Result<InternalDocument> {
    build_internal_document_with_objects(package, budget, load_image_data, include_comments, None)
}

fn build_internal_document_with_objects<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    budget: &mut SecurityBudget,
    load_image_data: bool,
    include_comments: bool,
    objects: Option<(&mut Vec<String>, &ExtractionConfig)>,
) -> crate::error::Result<InternalDocument> {
    ensure_content_is_not_encrypted(package, "odt", "OpenDocument Text")?;
    let image_data = pre_extract_images(package, load_image_data)?;
    let formula_data = pre_extract_formulas(package, budget)?;

    let Some(xml_content) = package.read_member_to_string("content.xml")? else {
        // A ZIP without content.xml is not an ODF document at all (#112):
        // there is no body to return, so `Ok` with an empty document would
        // silently tell the caller "this is the document" for something
        // that isn't one. Fail loudly instead.
        return Err(crate::error::XbergError::parsing(
            "ODT archive is missing content.xml; this is not a valid OpenDocument Text file",
        ));
    };

    let doc = Document::parse(&xml_content)
        .map_err(|e| crate::error::XbergError::parsing(format!("Failed to parse content.xml: {}", e)))?;

    let root = doc.root_element();
    if let Some((names, config)) = objects {
        *names = embedded_ole::referenced_objects(root, config);
    }
    let style_map = build_style_map(root);
    let mut list_style_map = build_list_style_map(root);
    // Named list styles (e.g. "L1") are commonly declared in styles.xml's
    // shared `office:styles` rather than content.xml's automatic-styles
    // (#104); merge them in without overriding a same-named style already
    // found in content.xml.
    // styles.xml is read once and shared with the header/footer pass below.
    let styles_xml = read_styles_xml(package)?;
    let styles_doc = match &styles_xml {
        StylesXml::Text(text) => Document::parse(text).ok(),
        _ => None,
    };
    if let Some(styles_doc) = &styles_doc {
        for (name, ordered) in build_list_style_map(styles_doc.root_element()) {
            list_style_map.entry(name).or_insert(ordered);
        }
    }
    let mut builder = InternalDocumentBuilder::new("odt");

    let mut tracked_changes_present = false;
    let mut revisions: Vec<DocumentRevision> = Vec::new();

    for body_child in root.children() {
        if body_child.tag_name().name() == "body" {
            for text_elem in body_child.children() {
                if text_elem.tag_name().name() == "drawing" {
                    push_drawing_text(text_elem, &mut builder, budget)?;
                }
                if matches!(text_elem.tag_name().name(), "text" | "spreadsheet") {
                    tracked_changes_present = text_elem.children().any(|n| n.tag_name().name() == "tracked-changes");

                    let change_map = parse_odt_tracked_changes(text_elem);
                    build_internal_elements(
                        text_elem,
                        &mut builder,
                        &style_map,
                        &list_style_map,
                        &image_data,
                        &formula_data,
                        budget,
                        &change_map,
                        &mut revisions,
                        include_comments,
                    )?;
                }
            }
        }
    }

    extract_odt_internal_headers_footers(&styles_xml, styles_doc.as_ref(), &mut builder);

    let mut internal_doc = builder.build();

    internal_doc.revisions = if tracked_changes_present { Some(revisions) } else { None };

    Ok(internal_doc)
}

/// Fail with `Encrypted` when the package's `content.xml` is encrypted. `format` is the
/// extension and `name` the format's full name.
pub(crate) fn ensure_content_is_not_encrypted<R: std::io::Read + std::io::Seek>(
    package: &mut Package<R>,
    format: &str,
    name: &str,
) -> crate::error::Result<()> {
    // The probe cuts an over-limit manifest short, so the limit is checked first. ~keep
    optional(package.read_member("META-INF/manifest.xml"))?;
    let member_cap = package.member_cap();
    if crate::core::mime::odf_content_is_encrypted(package.archive_mut(), member_cap) {
        let extension = format.to_ascii_uppercase();
        return Err(crate::error::XbergError::encrypted(
            format,
            format!("{extension} content.xml is encrypted; encrypted {name} files are not supported"),
        ));
    }

    Ok(())
}

/// Recursively walk ODT XML elements and populate the `InternalDocumentBuilder`.
///
/// `change_map` contains every `<text:changed-region>` parsed from
/// `<text:tracked-changes>`. When the walker encounters a `<text:change-start>`
/// or `<text:change>` body marker it looks up the region in `change_map` and
/// appends a `DocumentRevision` to `revisions`.
///
/// **Accepted-changes view** (matches DOCX behaviour): inserted text is emitted
/// into the extracted content as live text; deleted text is *not* emitted. The
/// revision list is the separate audit trail for deleted content.
///
/// Returns `Err` when any `SecurityBudget` limit is violated. Each top-level
/// child element consumes one `budget.step()` and emitted text bytes are
/// charged to `budget.account_text()`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_internal_elements(
    parent: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    style_map: &AHashMap<String, OdtStyleProps>,
    list_style_map: &AHashMap<String, bool>,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    budget: &mut SecurityBudget,
    change_map: &AHashMap<String, OdtChangeRegion>,
    revisions: &mut Vec<DocumentRevision>,
    include_comments: bool,
) -> crate::error::Result<()> {
    build_elements(
        parent.children(),
        builder,
        style_map,
        list_style_map,
        image_data,
        formula_data,
        budget,
        change_map,
        revisions,
        include_comments,
    )
}

/// [`build_internal_elements`] over a chosen run of sibling elements.
#[allow(clippy::too_many_arguments)]
fn build_elements<'a, 'input: 'a>(
    nodes: impl Iterator<Item = roxmltree::Node<'a, 'input>>,
    builder: &mut InternalDocumentBuilder,
    style_map: &AHashMap<String, OdtStyleProps>,
    list_style_map: &AHashMap<String, bool>,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    budget: &mut SecurityBudget,
    change_map: &AHashMap<String, OdtChangeRegion>,
    revisions: &mut Vec<DocumentRevision>,
    include_comments: bool,
) -> crate::error::Result<()> {
    use crate::types::document_structure::ContentLayer;

    let mut footnote_counter = 0u32;
    let mut comment_counter = 0u32;
    let mut paragraph_index: usize = 0;

    for node in nodes {
        budget.step()?;
        match node.tag_name().name() {
            "change-start" | "change" => {
                let change_id = node
                    .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "change-id"))
                    .or_else(|| node.attribute("text:change-id"));
                if let Some(id) = change_id {
                    if let Some(region) = change_map.get(id) {
                        let delta = match region.kind {
                            RevisionKind::Insertion => RevisionDelta {
                                content: if region.content_text.is_empty() {
                                    vec![]
                                } else {
                                    vec![DiffLine::Added(region.content_text.clone())]
                                },
                                ..Default::default()
                            },
                            RevisionKind::Deletion => RevisionDelta {
                                content: if region.content_text.is_empty() {
                                    vec![]
                                } else {
                                    vec![DiffLine::Removed(region.content_text.clone())]
                                },
                                ..Default::default()
                            },
                            RevisionKind::FormatChange | RevisionKind::Comment => RevisionDelta::default(),
                        };
                        revisions.push(DocumentRevision {
                            revision_id: id.to_string(),
                            author: region.author.clone(),
                            timestamp: region.timestamp.clone(),
                            kind: region.kind,
                            anchor: Some(RevisionAnchor::Paragraph { index: paragraph_index }),
                            delta,
                        });
                    } else {
                        tracing::warn!(
                            change_id = id,
                            "ODT body marker references unknown changed-region; skipping"
                        );
                    }
                }
            }
            "change-end" => {}
            "h" => {
                push_odt_heading(node, builder, style_map, formula_data, budget)?;
                for text_box in anchored_content(node).text_boxes {
                    build_nested_internal_elements(
                        text_box,
                        builder,
                        style_map,
                        list_style_map,
                        image_data,
                        formula_data,
                        budget,
                        change_map,
                        revisions,
                        include_comments,
                    )?;
                }
                paragraph_index += 1;
            }
            "frame" => {
                // A `draw:frame` reached directly here (not via the "p" arm's
                // descendant scan) is anchored to the page/paragraph rather
                // than wrapped in a `text:p` — commonly `text:anchor-type="page"`
                // (#100). It was previously invisible to this walker entirely.
                handle_odt_frame(node, image_data, formula_data, builder);
                for text_box in node.children().filter(|child| child.tag_name().name() == "text-box") {
                    build_nested_internal_elements(
                        text_box,
                        builder,
                        style_map,
                        list_style_map,
                        image_data,
                        formula_data,
                        budget,
                        change_map,
                        revisions,
                        include_comments,
                    )?;
                }
            }
            "p" => {
                let mut footnote_markers: Vec<(String, String)> = Vec::new();
                let line = own_line(node, budget)?;
                let inline_formulas = line.has_text().then_some(formula_data);
                let in_line: ahash::AHashSet<roxmltree::NodeId> = line
                    .frames
                    .iter()
                    .filter(|(_, in_line)| *in_line)
                    .map(|(frame, _)| frame.id())
                    .collect();

                let anchored = anchored_content(node);
                for &frame in &anchored.frames {
                    let inline = inline_formulas.filter(|_| in_line.contains(&frame.id()));
                    match inline.and_then(|formulas| inline_frame_formula(frame, formulas)) {
                        // `formulas` lists these after the formula blocks (`derive_formulas`), not by position. ~keep
                        Some(latex) => builder.record_formula(latex, None),
                        None => handle_odt_frame(frame, image_data, formula_data, builder),
                    }
                }

                for &child in &anchored.notes {
                    // The key prefix carries the note class (#118): "fn"
                    // for a footnote, "en" for an endnote. Both ref and
                    // definition are keyed identically so a consumer can
                    // tell the two apart from the anchor alone, since
                    // `ContentLayer`/`ElementKind` have no separate
                    // endnote variant to carry that distinction. ~keep
                    let key_prefix = if odt_note_label(child) == "endnote" { "en" } else { "fn" };
                    let note_id = child
                        .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "id"))
                        .or_else(|| child.attribute("text:id"));

                    for note_child in child.children() {
                        if note_child.tag_name().name() == "note-citation" {
                            let citation_text = extract_node_text(note_child).unwrap_or_default();
                            let citation_trimmed = citation_text.trim();
                            if !citation_trimmed.is_empty() {
                                footnote_counter += 1;
                                let key = note_id
                                    .map(|id| format!("{key_prefix}{id}"))
                                    .unwrap_or_else(|| format!("{key_prefix}{footnote_counter}"));
                                footnote_markers.push((citation_trimmed.to_string(), key));
                            }
                        }
                        if note_child.tag_name().name() == "note-body"
                            && let Some(note_text) = extract_node_text(note_child)
                        {
                            let trimmed = note_text.trim();
                            if !trimmed.is_empty() {
                                let key = note_id.map(|id| format!("{key_prefix}{id}")).unwrap_or_else(|| {
                                    if footnote_counter == 0 {
                                        footnote_counter += 1;
                                    }
                                    format!("{key_prefix}{footnote_counter}")
                                });
                                let def_idx = builder.push_footnote_definition(trimmed, &key, None);
                                builder.set_layer(def_idx, ContentLayer::Footnote);
                            }
                        }
                    }
                }

                for &child in anchored.annotations.iter().filter(|_| include_comments) {
                    footnote_markers.extend(push_odt_comment(child, builder, &mut comment_counter, "cmt"));
                }

                let (text, annotations, uris) = collect_odt_annotations(node, style_map, inline_formulas, budget)?;
                for uri in uris {
                    builder.push_uri(uri);
                }

                let (trimmed, annotations) = crate::types::builder::trim_text_and_annotations(&text, annotations);
                if !trimmed.is_empty() {
                    budget.account_text(trimmed.len())?;
                    builder.push_paragraph(trimmed, annotations, None, None);
                }
                // Renderers attach a `FootnoteRef` to the block it follows, so the references
                // go after the paragraph that cites them, not before it. ~keep
                for (marker, key) in &footnote_markers {
                    builder.push_footnote_ref(marker, key, None);
                }
                for text_box in anchored.text_boxes {
                    build_nested_internal_elements(
                        text_box,
                        builder,
                        style_map,
                        list_style_map,
                        image_data,
                        formula_data,
                        budget,
                        change_map,
                        revisions,
                        include_comments,
                    )?;
                }
                paragraph_index += 1;
            }
            "table" => {
                let (cells, first_row_is_header) = extract_table_rows(node, budget)?;
                if !cells.is_empty() {
                    let columns = first_row_is_header.then(|| cells[0].clone());
                    builder.push_table_from_cells_with_header(&cells, first_row_is_header, columns, None, None);
                }
            }
            "list" => {
                build_internal_list(
                    node,
                    builder,
                    style_map,
                    list_style_map,
                    image_data,
                    formula_data,
                    budget,
                    change_map,
                    revisions,
                    include_comments,
                )?;
            }
            "section" | "numbered-paragraph" => {
                build_nested_internal_elements(
                    node,
                    builder,
                    style_map,
                    list_style_map,
                    image_data,
                    formula_data,
                    budget,
                    change_map,
                    revisions,
                    include_comments,
                )?;
            }
            // Indexes (table of contents, illustration/table/object/user
            // indexes, the alphabetical index, and the bibliography) wrap
            // their rendered entries in `text:index-body`; without this arm
            // they fell through to `_ => {}` and their content was dropped
            // entirely (#100). ~keep
            "table-of-content" | "illustration-index" | "table-index" | "object-index" | "user-index"
            | "alphabetical-index" | "bibliography" => {
                if let Some(index_body) = node.children().find(|n| n.tag_name().name() == "index-body") {
                    build_nested_internal_elements(
                        index_body,
                        builder,
                        style_map,
                        list_style_map,
                        image_data,
                        formula_data,
                        budget,
                        change_map,
                        revisions,
                        include_comments,
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Push the body of a comment (`office:annotation`, #100) and return the marker and key of the reference to it,
/// or `None` for a comment without text.
///
/// A comment is the same shape as a footnote (an inline marker plus an out-of-line body), so it reuses the
/// footnote machinery rather than a dedicated `ElementKind`. The marker is the comment's author.
pub(crate) fn push_odt_comment(
    annotation: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    comment_counter: &mut u32,
    key_prefix: &str,
) -> Option<(String, String)> {
    let creator = annotation
        .children()
        .find(|n| n.tag_name().name() == "creator")
        .and_then(|n| n.text())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let body: String = annotation
        .children()
        .filter(|n| n.tag_name().name() == "p")
        .filter_map(extract_node_text)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if body.is_empty() {
        return None;
    }

    *comment_counter += 1;
    let annotation_name = annotation
        .attribute(("urn:oasis:names:tc:opendocument:xmlns:office:1.0", "name"))
        .or_else(|| annotation.attribute("office:name"));
    let key = annotation_name
        .map(|name| format!("{key_prefix}{name}"))
        .unwrap_or_else(|| format!("{key_prefix}{comment_counter}"));
    let marker = creator.unwrap_or_else(|| format!("comment {comment_counter}"));
    let def_idx = builder.push_footnote_definition(&body, &key, None);
    builder.set_layer(def_idx, crate::types::document_structure::ContentLayer::Footnote);
    Some((marker, key))
}

/// The URI a `text:a` or `draw:a` element points at, labelled with `label`.
pub(crate) fn odf_link_uri(link: roxmltree::Node, label: Option<String>) -> Option<ExtractedUri> {
    let url = link
        .attribute(("http://www.w3.org/1999/xlink", "href"))
        .or_else(|| link.attribute("xlink:href"))
        .filter(|url| !url.is_empty())?;
    let kind = if url.starts_with('#') {
        UriKind::Anchor
    } else if url.starts_with("mailto:") {
        UriKind::Email
    } else {
        UriKind::Hyperlink
    };
    Some(ExtractedUri {
        url: url.to_string(),
        label,
        page: None,
        kind,
    })
}

/// Push a `text:h` heading. A heading with text of its own keeps an as-char formula in that text, as a
/// paragraph does; any other formula in its line follows it as a block, so the equation stays in the heading's
/// section. A heading's notes and comments are not written, so a formula inside one is left out with them.
fn push_odt_heading(
    node: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    style_map: &AHashMap<String, OdtStyleProps>,
    formula_data: &AHashMap<String, String>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<()> {
    let line = own_line(node, budget)?;
    let inline_formulas = line.has_text().then_some(formula_data);
    let (text, annotations, uris) = collect_odt_annotations(node, style_map, inline_formulas, budget)?;
    for uri in uris {
        builder.push_uri(uri);
    }
    let (trimmed, mut annotations) = crate::types::builder::trim_text_and_annotations(&text, annotations);
    if !trimmed.is_empty() {
        budget.account_text(trimmed.len())?;
        let level = node
            .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "outline-level"))
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(1);
        let index = builder.push_heading(level, trimmed, None, None);
        // Only the math: ODT headings carry no span-style or link annotations. ~keep
        annotations.retain(|span| span.kind.math_display().is_some());
        if !annotations.is_empty() {
            builder.set_annotations(index, annotations);
        }
    }
    for &(frame, in_line) in &line.frames {
        match inline_formulas
            .filter(|_| in_line)
            .and_then(|formulas| inline_frame_formula(frame, formulas))
        {
            Some(latex) => builder.record_formula(latex, None),
            None => {
                let latex = frame_formula(frame, formula_data).unwrap_or_default();
                if !latex.is_empty() {
                    builder.push_formula(latex, None, None);
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_nested_internal_elements(
    parent: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    style_map: &AHashMap<String, OdtStyleProps>,
    list_style_map: &AHashMap<String, bool>,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    budget: &mut SecurityBudget,
    change_map: &AHashMap<String, OdtChangeRegion>,
    revisions: &mut Vec<DocumentRevision>,
    include_comments: bool,
) -> crate::error::Result<()> {
    with_nested_budget(budget, |budget| {
        build_internal_elements(
            parent,
            builder,
            style_map,
            list_style_map,
            image_data,
            formula_data,
            budget,
            change_map,
            revisions,
            include_comments,
        )
    })
}

fn with_nested_budget<T>(
    budget: &mut SecurityBudget,
    nested: impl FnOnce(&mut SecurityBudget) -> crate::error::Result<T>,
) -> crate::error::Result<T> {
    if let Err(error) = budget.enter() {
        budget.leave();
        return Err(error.into());
    }
    let result = nested(budget);
    budget.leave();
    result
}

/// Build list structure from an ODT `text:list` element for InternalDocumentBuilder.
///
/// Resolves the list's own `text:style-name` against `list_style_map` to
/// determine whether it is ordered (numbered) or unordered (bulleted); a
/// nested `text:list` resolves its own style-name independently rather than
/// inheriting the parent's (#104: every ODT list was previously hardcoded
/// unordered regardless of its actual style).
#[allow(clippy::too_many_arguments)]
fn build_internal_list(
    list_node: roxmltree::Node,
    builder: &mut InternalDocumentBuilder,
    style_map: &AHashMap<String, OdtStyleProps>,
    list_style_map: &AHashMap<String, bool>,
    image_data: &AHashMap<String, (Bytes, String)>,
    formula_data: &AHashMap<String, String>,
    budget: &mut SecurityBudget,
    change_map: &AHashMap<String, OdtChangeRegion>,
    revisions: &mut Vec<DocumentRevision>,
    include_comments: bool,
) -> crate::error::Result<()> {
    let ordered = list_node
        .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "style-name"))
        .or_else(|| list_node.attribute("text:style-name"))
        .and_then(|name| list_style_map.get(name))
        .copied()
        .unwrap_or(false);

    // A list header is a paragraph without a number or bullet, so it precedes the list's own items. ~keep
    for header in list_node
        .children()
        .filter(|child| child.tag_name().name() == "list-header")
    {
        build_nested_internal_elements(
            header,
            builder,
            style_map,
            list_style_map,
            image_data,
            formula_data,
            budget,
            change_map,
            revisions,
            include_comments,
        )?;
    }

    builder.push_list(ordered);
    for item in list_node.children() {
        if item.tag_name().name() == "list-item" {
            for child in item.children() {
                match child.tag_name().name() {
                    "p" | "h" => {
                        if let Some(text) = extract_node_text(child) {
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                builder.push_list_item(trimmed, ordered, vec![], None, None);
                            }
                        }
                        // An item holds its formula and its images in a frame,
                        // which the text above does not carry. Each one follows
                        // the item that holds it, so the order of the document
                        // survives.
                        for desc in child.descendants() {
                            if desc.tag_name().name() == "frame" {
                                handle_odt_frame(desc, image_data, formula_data, builder);
                            }
                        }
                    }
                    "list" => {
                        with_nested_budget(budget, |budget| {
                            build_internal_list(
                                child,
                                builder,
                                style_map,
                                list_style_map,
                                image_data,
                                formula_data,
                                budget,
                                change_map,
                                revisions,
                                include_comments,
                            )
                        })?;
                    }
                    "number" | "soft-page-break" => {}
                    // Indentation between the children must not spend a nesting level. ~keep
                    _ if !child.is_element() => {}
                    _ => {
                        with_nested_budget(budget, |budget| {
                            build_elements(
                                std::iter::once(child),
                                builder,
                                style_map,
                                list_style_map,
                                image_data,
                                formula_data,
                                budget,
                                change_map,
                                revisions,
                                include_comments,
                            )
                        })?;
                    }
                }
            }
        }
    }
    builder.end_list();
    Ok(())
}

/// The `styles.xml` member as read from the archive.
enum StylesXml {
    Missing,
    Unreadable,
    Text(String),
}

fn read_styles_xml<R: std::io::Read + std::io::Seek>(package: &mut Package<R>) -> crate::error::Result<StylesXml> {
    match package.read_member_to_string("styles.xml") {
        Ok(Some(styles_xml)) => Ok(StylesXml::Text(styles_xml)),
        Ok(None) => Ok(StylesXml::Missing),
        Err(error @ crate::error::XbergError::Security { .. }) => Err(error),
        Err(_) => Ok(StylesXml::Unreadable),
    }
}

/// Extract headers and footers from the already-read styles.xml for InternalDocumentBuilder.
///
/// `parsed` is `None` when the text did not parse as XML.
fn extract_odt_internal_headers_footers(
    styles_xml: &StylesXml,
    parsed: Option<&Document<'_>>,
    builder: &mut InternalDocumentBuilder,
) {
    use crate::types::document_structure::ContentLayer;

    match styles_xml {
        StylesXml::Missing => return,
        StylesXml::Unreadable => {
            // The member exists but could not be decoded: unlike a missing
            // styles.xml (an ODT with no headers/footers at all, which is not a
            // loss), this is a real document whose header/footer content is now
            // unreadable (#171).
            builder.add_warning(crate::core::diagnostics::warning(
                ODT_WARNING_SOURCE,
                "styles.xml could not be read as text; any headers and footers it defines were not extracted",
            ));
            return;
        }
        StylesXml::Text(_) => {}
    }

    let Some(doc) = parsed else {
        builder.add_warning(crate::core::diagnostics::warning(
            ODT_WARNING_SOURCE,
            "styles.xml could not be parsed as XML; any headers and footers it defines were not extracted",
        ));
        return;
    };

    for node in doc.root_element().descendants() {
        match node.tag_name().name() {
            "header" => {
                if let Some(text) = extract_node_text(node) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let idx = builder.push_paragraph(trimmed, vec![], None, None);
                        builder.set_layer(idx, ContentLayer::Header);
                    }
                }
            }
            "footer" => {
                if let Some(text) = extract_node_text(node) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        let idx = builder.push_paragraph(trimmed, vec![], None, None);
                        builder.set_layer(idx, ContentLayer::Footer);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Collect text and annotations from an ODT paragraph/heading node's children.
///
/// Walks `<text:span>` children, resolves their `text:style-name` against the
/// style map, and produces byte-offset `TextAnnotation`s. Delegates to
/// [`collect_inline_run`], which recurses so that spans nested inside spans
/// and `text:a` wrapping a styled `text:span` are not truncated (#93, #94).
fn collect_odt_annotations(
    node: roxmltree::Node,
    style_map: &AHashMap<String, OdtStyleProps>,
    inline_formulas: Option<&AHashMap<String, String>>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<(String, Vec<crate::types::TextAnnotation>, Vec<ExtractedUri>)> {
    let mut text = String::new();
    let mut annotations = Vec::new();
    let mut uris = Vec::new();
    let sources = InlineSources {
        style_map,
        inline_formulas,
    };

    collect_inline_run(node, sources, &mut text, &mut annotations, &mut uris, budget)?;

    if text.is_empty()
        && let Some(t) = node.text()
    {
        text = t.to_string();
    }

    Ok((text, annotations, uris))
}

/// What an inline walk reads: the span styles, and the formulas written into the text where their as-char
/// frame sits, or `None` where every formula frame is a block of its own.
#[derive(Clone, Copy)]
struct InlineSources<'a> {
    style_map: &'a AHashMap<String, OdtStyleProps>,
    inline_formulas: Option<&'a AHashMap<String, String>>,
}

/// Recursively walk the inline children of a paragraph/heading/span/anchor
/// node, accumulating flattened text plus byte-offset annotations.
///
/// Recursing (instead of reading only `child.text()`, which roxmltree
/// resolves to just the first text-node child) is what lets this survive
/// `text:span` nested inside `text:span` and `text:a` wrapping a styled
/// `text:span` — both silently dropped everything past the first level
/// before this fix (#93, #94).
fn collect_inline_run(
    node: roxmltree::Node,
    sources: InlineSources,
    text: &mut String,
    annotations: &mut Vec<crate::types::TextAnnotation>,
    uris: &mut Vec<ExtractedUri>,
    budget: &mut SecurityBudget,
) -> crate::error::Result<()> {
    use crate::types::builder;
    use crate::types::document_structure::{AnnotationKind, TextAnnotation};

    for child in node.children() {
        if let Some(latex) = sources
            .inline_formulas
            .and_then(|formulas| inline_frame_formula(child, formulas))
        {
            if !latex.is_empty() {
                let start = text.len() as u32;
                text.push('$');
                text.push_str(latex);
                text.push('$');
                annotations.push(TextAnnotation {
                    start,
                    end: text.len() as u32,
                    kind: AnnotationKind::math(false),
                });
            }
            continue;
        }
        match child.tag_name().name() {
            "span" => {
                let start = text.len() as u32;
                with_nested_budget(budget, |budget| {
                    collect_inline_run(child, sources, text, annotations, uris, budget)
                })?;
                let end = text.len() as u32;
                if end == start {
                    continue;
                }

                let style_name = child
                    .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "style-name"))
                    .or_else(|| child.attribute("text:style-name"));
                if let Some(name) = style_name
                    && let Some(props) = sources.style_map.get(name)
                {
                    if props.bold {
                        annotations.push(builder::bold(start, end));
                    }
                    if props.italic {
                        annotations.push(builder::italic(start, end));
                    }
                    if props.underline {
                        annotations.push(builder::underline(start, end));
                    }
                    if props.strikethrough {
                        annotations.push(builder::strikethrough(start, end));
                    }
                    if let Some(ref color) = props.color {
                        annotations.push(TextAnnotation {
                            start,
                            end,
                            kind: AnnotationKind::Color { value: color.clone() },
                        });
                    }
                    if let Some(ref size) = props.font_size {
                        annotations.push(TextAnnotation {
                            start,
                            end,
                            kind: AnnotationKind::FontSize { value: size.clone() },
                        });
                    }
                }
            }
            // A frame holds no text of the line: its text box is read as blocks of its own, and its title and
            // description describe its image. ~keep
            "frame" => {}
            "tab" => {
                text.push('\t');
            }
            "s" => {
                text.extend(std::iter::repeat_n(' ', odf_space_run(child)));
            }
            "line-break" => {
                text.push('\n');
            }
            "note" | "annotation" | "annotation-end" => {
                // Footnotes/endnotes are collected separately by the caller
                // (dedicated marker + definition pass); comments are handled
                // as their own elements (#100). Neither belongs inline here.
            }
            name if is_odf_dropped_field(name) => {
                // Field placeholder (page-number/page-count/date/time/
                // file-name/author-name, ...): ODF writers cache the field's
                // last-computed *display* value as the element's text content
                // so a reader without a live layout engine still sees
                // something, but that cached value is meaningless outside
                // the authoring application — page numbers depend on
                // pagination this extractor never performs, and a cached
                // date/time/filename/author is stale or context-dependent.
                // Emitting it verbatim also risks leaking the literal
                // editor-placeholder text (e.g. LibreOffice's `<number>`) as
                // if it were real document content (#69). Drop the field
                // rather than resolve it. ~keep
            }
            "a" => {
                let start = text.len() as u32;
                with_nested_budget(budget, |budget| {
                    collect_inline_run(child, sources, text, annotations, uris, budget)
                })?;
                let end = text.len() as u32;
                // A linked frame adds nothing to the line, and its target is still a URI of the document. ~keep
                if end == start && !child.children().any(|n| n.tag_name().name() == "frame") {
                    continue;
                }

                let link_text = (end > start).then(|| text[start as usize..end as usize].to_string());
                if let Some(uri) = odf_link_uri(child, link_text) {
                    if uri.label.is_some() {
                        annotations.push(builder::link(start, end, &uri.url, None));
                    }
                    uris.push(uri);
                }
            }
            _ => {
                if child.is_text() {
                    text.push_str(child.text().unwrap_or_default());
                } else if child.children().all(|grandchild| grandchild.is_text()) {
                    // A leaf element holds nothing but text, so it is read in
                    // place without spending a nesting level.
                    for grandchild in child.children() {
                        text.push_str(grandchild.text().unwrap_or_default());
                    }
                } else {
                    // Unknown wrapper element (e.g. `text:ruby`, `text:meta`,
                    // `text:bookmark-ref`): recurse rather than keep only its
                    // first text node, which drops everything after a nested
                    // element.
                    with_nested_budget(budget, |budget| {
                        collect_inline_run(child, sources, text, annotations, uris, budget)
                    })?;
                }
            }
        }
    }
    Ok(())
}

/// Upper bound on the spaces one `text:s` element expands to. `text:c` is an
/// unbounded integer, so a few bytes of XML could otherwise ask for gigabytes.
const MAX_ODF_SPACE_RUN: usize = 256;

/// Number of spaces a `text:s` element stands for: its `text:c` count, 1 when
/// the attribute is absent or not a positive number, capped at
/// [`MAX_ODF_SPACE_RUN`].
fn odf_space_run(node: roxmltree::Node) -> usize {
    node.attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "c"))
        .or_else(|| node.attribute("text:c"))
        .and_then(|count| count.trim().parse::<usize>().ok())
        .filter(|&count| count > 0)
        .unwrap_or(1)
        .min(MAX_ODF_SPACE_RUN)
}

/// ODF pagination field elements whose cached display text must not be emitted
/// as literal document content (#69).
///
/// `text:page-number` and `text:page-count` depend on a pagination pass this
/// extractor never performs, so there is no value it could resolve them to.
/// What they *do* carry is whatever the authoring application last cached as
/// the field's display text — and for a slide master, LibreOffice Impress
/// caches its own editor placeholder, the literal string `<number>`. Emitting
/// that verbatim puts a stray pseudo-tag into the extracted content.
///
/// Deliberately limited to the pagination fields. The sibling fields
/// (`text:date`, `text:time`, `text:file-name`, `text:author-name`) cache a
/// real last-computed value rather than a placeholder, and that value is text
/// the document visibly displays, so dropping them would lose content.
fn is_odf_dropped_field(tag_name: &str) -> bool {
    matches!(tag_name, "page-number" | "page-count")
}

/// ODF table namespace, used to resolve `table:*` attributes.
const ODF_TABLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";

/// One `table:table-cell` or `table:covered-table-cell` as written.
struct OdfCell {
    text: String,
    repeat: usize,
}

/// The value of a `table:number-*-repeated` attribute, 1 when it is absent or not a positive number.
fn odf_repeat(node: roxmltree::Node, name: &str) -> usize {
    node.attribute((ODF_TABLE_NS, name))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&count| count > 0)
        .unwrap_or(1)
}

/// The rows of a table in order, through its header, group and plain row containers, each flagged when
/// it lies in `table:table-header-rows`.
fn table_row_nodes<'a, 'input>(table_node: roxmltree::Node<'a, 'input>) -> Vec<(roxmltree::Node<'a, 'input>, bool)> {
    let mut rows = Vec::new();
    let mut pending: Vec<_> = table_node.children().rev().map(|child| (child, false)).collect();
    while let Some((node, in_header)) = pending.pop() {
        match node.tag_name().name() {
            "table-row" => rows.push((node, in_header)),
            name @ ("table-header-rows" | "table-row-group" | "table-rows") => {
                let in_header = in_header || name == "table-header-rows";
                pending.extend(node.children().rev().map(|child| (child, in_header)));
            }
            _ => {}
        }
    }
    rows
}

/// The cells of a table row. A covered cell holds its column but none of the text.
fn extract_row_cells(row_node: roxmltree::Node, depth: usize) -> Vec<OdfCell> {
    row_node
        .children()
        .filter_map(|cell_node| {
            let text = match cell_node.tag_name().name() {
                "table-cell" => node_text_at(cell_node, depth).unwrap_or_default().trim().to_string(),
                "covered-table-cell" => String::new(),
                _ => return None,
            };
            Some(OdfCell {
                text,
                repeat: odf_repeat(cell_node, "number-columns-repeated"),
            })
        })
        .collect()
}

/// The cells of an ODF table element as a grid, and whether its first row is declared a header row.
///
/// Repeated columns and repeated rows are written out, except a trailing run of repeated empty cells and
/// the repeats of an empty row, which only pad a sheet to its full size. The grid is charged to `budget`
/// before it is built.
pub(crate) fn extract_table_rows(
    table_node: roxmltree::Node,
    budget: &mut SecurityBudget,
) -> crate::error::Result<(Vec<Vec<String>>, bool)> {
    struct Row {
        cells: Vec<OdfCell>,
        columns: usize,
        copies: usize,
    }

    let mut rows = Vec::new();
    let mut width = 1;
    let mut first_row_is_header = false;
    for (row_node, in_header) in table_row_nodes(table_node) {
        let cells = extract_row_cells(row_node, 0);
        if cells.is_empty() {
            continue;
        }
        first_row_is_header |= in_header && rows.is_empty();
        let total = |cells: &[OdfCell]| cells.iter().fold(0usize, |sum, cell| sum.saturating_add(cell.repeat));
        let columns = total(&cells);
        let blank_from = cells
            .iter()
            .rposition(|cell| !cell.text.is_empty())
            .map_or(0, |i| i + 1);
        let blank_tail = &cells[blank_from..];
        let used = if blank_tail.iter().any(|cell| cell.repeat > 1) {
            columns - total(blank_tail)
        } else {
            columns
        };
        width = width.max(used);
        let copies = if blank_from == 0 {
            1
        } else {
            odf_repeat(row_node, "number-rows-repeated")
        };
        rows.push(Row { cells, columns, copies });
    }

    let mut cell_count = 0usize;
    let mut repeated_bytes = 0usize;
    for row in &rows {
        let mut left = row.columns.min(width);
        cell_count = cell_count.saturating_add(left.saturating_mul(row.copies));
        for cell in &row.cells {
            let written = cell.repeat.min(left);
            left -= written;
            let repeats = written.saturating_mul(row.copies).saturating_sub(1);
            repeated_bytes = repeated_bytes.saturating_add(cell.text.len().saturating_mul(repeats));
        }
    }
    budget.add_cells(cell_count)?;
    budget.account_text(repeated_bytes)?;

    let mut grid = Vec::new();
    for row in rows {
        let length = row.columns.min(width);
        let mut cells = Vec::with_capacity(length);
        for cell in row.cells {
            let written = cell.repeat.min(length - cells.len());
            cells.extend(std::iter::repeat_n(cell.text, written));
        }
        grid.extend(std::iter::repeat_n(cells, row.copies));
    }
    Ok((grid, first_row_is_header))
}

/// Extract text from a single XML node, handling spans, formatting, and
/// nested block content.
///
/// Used for contexts that can only carry a single flat string — table
/// cells, list items, header/footer paragraphs, frame descriptions — where
/// [`collect_odt_annotations`]'s richer element output has nowhere to go.
///
/// Recurses into every child rather than reading only `child.text()`, so
/// spans/paragraphs/lists/tables nested arbitrarily deep are no longer
/// silently dropped (#93, #117): a nested `text:list` or `text:table` is
/// flattened inline instead of vanishing, and a `text:note` is rendered as a
/// bracketed `[footnote: ...]`/`[endnote: ...]` aside (#118) instead of being
/// lost outright. `office:annotation` (a comment) is intentionally skipped
/// here — comments are extracted as their own elements from paragraph body
/// text (#100) and would otherwise leak into cell/list-item text.
///
/// # Arguments
/// * `node` - The XML node to extract text from
///
/// Elements nested past [`MAX_NODE_TEXT_NESTING`] contribute their text without its structure.
///
/// # Returns
/// * `Option<String>` - The extracted text with formatting preserved
pub(crate) fn extract_node_text(node: roxmltree::Node) -> Option<String> {
    node_text_at(node, 0)
}

/// Deepest element nesting [`extract_node_text`] reads structurally.
const MAX_NODE_TEXT_NESTING: usize = 128;

/// Every descendant text node of `node`, one line per paragraph or heading, without recursing.
pub(crate) fn descendant_text(node: roxmltree::Node) -> Option<String> {
    let mut text = String::new();
    let mut pending = vec![node];
    while let Some(descendant) = pending.pop() {
        // A comment's body is not document text.
        if descendant.tag_name().name() == "annotation" {
            continue;
        }
        pending.extend(descendant.children().rev());
        if descendant.is_text() {
            text.push_str(descendant.text().unwrap_or_default());
            continue;
        }
        match descendant.tag_name().name() {
            "p" | "h" if !text.is_empty() && !text.ends_with('\n') => text.push('\n'),
            "s" => text.push_str(&" ".repeat(odf_space_run(descendant))),
            "tab" => text.push('\t'),
            "line-break" => text.push('\n'),
            _ => {}
        }
    }
    (!text.is_empty()).then_some(text)
}

fn node_text_at(node: roxmltree::Node, depth: usize) -> Option<String> {
    if depth >= MAX_NODE_TEXT_NESTING {
        return descendant_text(node);
    }

    let mut text_parts: Vec<String> = Vec::new();

    for child in node.children() {
        match child.tag_name().name() {
            "tab" => {
                text_parts.push("\t".to_string());
            }
            "s" => {
                text_parts.push(" ".repeat(odf_space_run(child)));
            }
            "line-break" => {
                text_parts.push("\n".to_string());
            }
            "annotation" | "annotation-end" => {}
            name if is_odf_dropped_field(name) => {
                // See `is_odf_dropped_field`: a field's cached display text
                // (e.g. a slide master's page-number placeholder) is not
                // real document content and must not be emitted verbatim
                // (#69).
            }
            "note" => {
                if let Some(note_text) = extract_note_inline(child, depth + 1) {
                    push_block_text(&mut text_parts, note_text);
                }
            }
            "p" | "h" | "list" | "list-item" => {
                if let Some(text) = node_text_at(child, depth + 1) {
                    push_block_text(&mut text_parts, text);
                }
            }
            "table" => {
                if let Some(text) = extract_table_inline(child, depth + 1) {
                    push_block_text(&mut text_parts, text);
                }
            }
            _ => {
                if child.is_text() {
                    text_parts.push(child.text().unwrap_or_default().to_string());
                } else if child.has_children()
                    && let Some(text) = node_text_at(child, depth + 1)
                {
                    // A span or link is read whole: its first text node alone
                    // loses whatever follows a nested span, space or tab.
                    text_parts.push(text);
                }
            }
        }
    }

    if text_parts.is_empty() {
        node.text().map(|s| s.to_string())
    } else {
        Some(text_parts.join(""))
    }
}

/// Append a block-level chunk of already-flattened text to `text_parts`,
/// separating it from whatever preceded it with a newline so nested
/// paragraphs/lists/tables/notes don't run into adjacent text (#117).
fn push_block_text(text_parts: &mut Vec<String>, text: String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if !text_parts.is_empty() {
        text_parts.push("\n".to_string());
    }
    text_parts.push(trimmed.to_string());
}

/// Flatten a `text:note` (footnote or endnote) into an inline aside for
/// contexts that cannot host a separate footnote element, such as a table
/// cell or list item (#117). Labels the aside by `text:note-class` so
/// footnotes and endnotes remain distinguishable even when flattened
/// (#118).
fn extract_note_inline(note: roxmltree::Node, depth: usize) -> Option<String> {
    let label = odt_note_label(note);

    let citation = note
        .children()
        .find(|n| n.tag_name().name() == "note-citation")
        .and_then(|n| node_text_at(n, depth))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let body = note
        .children()
        .find(|n| n.tag_name().name() == "note-body")
        .and_then(|n| node_text_at(n, depth))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    match (citation, body) {
        (Some(c), Some(b)) => Some(format!("[{label} {c}: {b}]")),
        (None, Some(b)) => Some(format!("[{label}: {b}]")),
        (Some(c), None) => Some(format!("[{label} {c}]")),
        (None, None) => None,
    }
}

/// Resolve a `text:note`'s `text:note-class` to a human-readable label,
/// defaulting to `"footnote"` per the ODF spec when the attribute is absent
/// (#118).
fn odt_note_label(note: roxmltree::Node) -> &'static str {
    let note_class = note
        .attribute(("urn:oasis:names:tc:opendocument:xmlns:text:1.0", "note-class"))
        .or_else(|| note.attribute("text:note-class"))
        .unwrap_or("footnote");
    if note_class == "endnote" { "endnote" } else { "footnote" }
}

/// Flatten a nested `text:table` (a table inside a table cell or list item)
/// into row-per-line, cell-joined inline text (#117). The outer flat-string
/// contexts this feeds into cannot host a real nested `Table` element.
fn extract_table_inline(table_node: roxmltree::Node, depth: usize) -> Option<String> {
    let rows: Vec<String> = table_row_nodes(table_node)
        .into_iter()
        .filter_map(|(row_node, _)| {
            let cells = extract_row_cells(row_node, depth);
            (!cells.is_empty()).then(|| {
                let texts: Vec<&str> = cells.iter().map(|cell| cell.text.as_str()).collect();
                texts.join(" | ")
            })
        })
        .collect();
    (!rows.is_empty()).then(|| rows.join("\n"))
}

#[cfg(test)]
fn extract_odt_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
    extract_odt_with_objects_sync(content, mime_type, config).map(|(doc, _)| doc)
}

fn extract_odt_with_objects_sync(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<(InternalDocument, Vec<(String, Vec<u8>)>)> {
    tracing::debug!(format = "odt", size_bytes = content.len(), "extraction starting");
    let limits = config.security_limits.clone().unwrap_or_default();

    let content = if matches!(mime_type, FODT_MIME_TYPE | FODS_MIME_TYPE) {
        Cow::Owned(package_flat_document(content)?)
    } else {
        Cow::Borrowed(content)
    };
    let mut package = Package::open(Cursor::new(content.as_ref()), &limits)?;

    let mut budget = SecurityBudget::from_config(config);
    let include_comments = config
        .content_filter
        .as_ref()
        .is_none_or(|filter| filter.include_comments);
    let mut object_names = Vec::new();
    let collect_objects = (mime_type == "application/vnd.oasis.opendocument.text" && config.max_archive_depth > 0)
        .then_some((&mut object_names, config));
    let mut doc = build_internal_document_with_objects(
        &mut package,
        &mut budget,
        config.needs_image_data(),
        include_comments,
        collect_objects,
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

    let properties = office_metadata::read_properties(&mut package, "meta.xml", office_metadata::parse_odt_properties);
    if let Some(odt_props) = optional(properties)? {
        if let Some(title) = odt_props.title {
            metadata_map.insert(Cow::Borrowed(metadata_keys::TITLE), serde_json::Value::String(title));
        }
        if let Some(creator) = odt_props.creator {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::AUTHORS),
                serde_json::Value::Array(vec![serde_json::Value::String(creator.clone())]),
            );
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::CREATED_BY),
                serde_json::Value::String(creator),
            );
        }
        if let Some(initial_creator) = odt_props.initial_creator {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::INITIAL_CREATOR),
                serde_json::Value::String(initial_creator),
            );
        }
        if let Some(subject) = odt_props.subject {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::SUBJECT),
                serde_json::Value::String(subject),
            );
        }
        if let Some(keywords) = odt_props.keywords {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::KEYWORDS),
                serde_json::Value::String(keywords),
            );
        }
        if let Some(description) = odt_props.description {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::DESCRIPTION),
                serde_json::Value::String(description),
            );
        }
        if let Some(creation_date) = odt_props.creation_date {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::CREATED_AT),
                serde_json::Value::String(creation_date),
            );
        }
        if let Some(date) = odt_props.date {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::MODIFIED_AT),
                serde_json::Value::String(date),
            );
        }
        if let Some(language) = odt_props.language {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::LANGUAGE),
                serde_json::Value::String(language),
            );
        }
        if let Some(generator) = odt_props.generator {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::GENERATOR),
                serde_json::Value::String(generator),
            );
        }
        if let Some(editing_duration) = odt_props.editing_duration {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::EDITING_DURATION),
                serde_json::Value::String(editing_duration),
            );
        }
        if let Some(editing_cycles) = odt_props.editing_cycles {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::EDITING_CYCLES),
                serde_json::Value::String(editing_cycles),
            );
        }
        if let Some(page_count) = odt_props.page_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::PAGE_COUNT),
                serde_json::Value::Number(page_count.into()),
            );
        }
        if let Some(word_count) = odt_props.word_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::WORD_COUNT),
                serde_json::Value::Number(word_count.into()),
            );
        }
        if let Some(character_count) = odt_props.character_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::CHARACTER_COUNT),
                serde_json::Value::Number(character_count.into()),
            );
        }
        if let Some(paragraph_count) = odt_props.paragraph_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::PARAGRAPH_COUNT),
                serde_json::Value::Number(paragraph_count.into()),
            );
        }
        if let Some(table_count) = odt_props.table_count {
            metadata_map.insert(
                Cow::Borrowed(metadata_keys::TABLE_COUNT),
                serde_json::Value::Number(table_count.into()),
            );
        }
        if let Some(image_count) = odt_props.image_count {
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
        format = "odt",
        "extraction complete"
    );
    let (objects, warnings) =
        crate::extraction::ooxml_embedded::read_referenced_ole_objects(&mut package, object_names, "odt", config);
    doc.processing_warnings.extend(warnings);
    Ok((doc, objects))
}

async fn finish_odt_children(
    (mut doc, objects): (InternalDocument, Vec<(String, Vec<u8>)>),
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let (children, warnings) =
        crate::extraction::ooxml_embedded::extract_read_ole_objects(objects, "odt", config).await;
    if !children.is_empty() {
        doc.children = Some(children);
    }
    doc.processing_warnings.extend(warnings);
    Ok(doc)
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for OdtExtractor {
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
                move || extract_odt_with_objects_sync(&content, &mime_type, &config)
            },
            || extract_odt_with_objects_sync(content, mime_type, config),
        )
        .await?;
        finish_odt_children(parsed, config).await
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
                move || extract_odt_with_objects_sync(&content, &mime_type, &config)
            },
            || extract_odt_with_objects_sync(&content, mime_type, config),
        )
        .await?;
        finish_odt_children(parsed, config).await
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
            extract_odt_with_objects_sync(&content, &mime_type, &config_owned)
        })
        .await
        .map_err(crate::core::runtime::join_error)??;
        finish_odt_children(parsed, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "application/vnd.oasis.opendocument.text",
            OTT_MIME_TYPE,
            FODT_MIME_TYPE,
            FODS_MIME_TYPE,
            ODG_MIME_TYPE,
        ]
    }

    fn priority(&self) -> i32 {
        60
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_package(bytes: Vec<u8>) -> Package<Cursor<Vec<u8>>> {
        Package::open(Cursor::new(bytes), &Default::default()).unwrap()
    }

    #[tokio::test]
    async fn test_odt_extractor_plugin_interface() {
        let extractor = OdtExtractor::new();
        assert_eq!(extractor.name(), "odt-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 60);
        assert_eq!(
            extractor.supported_mime_types(),
            [
                "application/vnd.oasis.opendocument.text",
                "application/vnd.oasis.opendocument.text-template",
                "application/vnd.oasis.opendocument.text-flat-xml",
                "application/vnd.oasis.opendocument.spreadsheet-flat-xml",
                "application/vnd.oasis.opendocument.graphics",
            ]
        );
    }

    #[tokio::test]
    async fn test_odt_extractor_supports_odt() {
        let extractor = OdtExtractor::new();
        assert!(
            extractor
                .supported_mime_types()
                .contains(&"application/vnd.oasis.opendocument.text")
        );
    }

    #[tokio::test]
    async fn test_odt_extractor_default() {
        let extractor = OdtExtractor;
        assert_eq!(extractor.name(), "odt-extractor");
    }

    #[tokio::test]
    async fn test_odt_extractor_initialize_shutdown() {
        let extractor = OdtExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    /// The OASIS OpenDocument specification anchors all of its formula objects
    /// inside list items, and reported none of them.
    #[test]
    fn test_formula_in_a_list_item_reaches_the_document_after_its_item() {
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:xlink="http://www.w3.org/1999/xlink">
 <office:body><office:text>
  <text:list><text:list-item><text:p>First item
   <draw:frame><draw:object xlink:href="./Object 1"/></draw:frame>
  </text:p></text:list-item></text:list>
 </office:text></office:body></office:document-content>"#;
        let object = r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>x</mi></math>"#;

        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("content.xml", options).unwrap();
            std::io::Write::write_all(&mut writer, content.as_bytes()).unwrap();
            writer.start_file("Object 1/content.xml", options).unwrap();
            std::io::Write::write_all(&mut writer, object.as_bytes()).unwrap();
            writer.finish().unwrap();
        }

        let mut package = open_package(buffer);
        let mut budget = SecurityBudget::with_defaults();
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extracts");

        let kinds: Vec<&crate::types::internal::ElementKind> = doc.elements.iter().map(|e| &e.kind).collect();
        let formula_at = kinds
            .iter()
            .position(|k| matches!(k, crate::types::internal::ElementKind::Formula))
            .expect("the list item's formula reaches the document");
        let item_at = kinds
            .iter()
            .position(|k| matches!(k, crate::types::internal::ElementKind::ListItem { .. }))
            .expect("the list item is present");
        assert!(
            formula_at > item_at,
            "the equation follows the item that holds it, got kinds {kinds:?}"
        );
    }

    fn extract_formula_odt(body: &str) -> InternalDocument {
        try_extract_formula_odt(body).expect("extracts")
    }

    fn try_extract_formula_odt(body: &str) -> crate::error::Result<InternalDocument> {
        let content = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[
            ("content.xml", &content),
            (
                "Object 1/content.xml",
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><msup><mi>a</mi><mn>2</mn></msup></math>"#,
            ),
            (
                "Object 2/content.xml",
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>y</mi></math>"#,
            ),
            (
                "Object 3/content.xml",
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mspace/></math>"#,
            ),
            (
                "Object 4/content.xml",
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>&#x3B1;</mi></math>"#,
            ),
        ]);
        let mut budget = SecurityBudget::with_defaults();
        build_internal_document(&mut package, &mut budget, true, true)
    }

    fn formula_frame(anchor: &str, object: u8) -> String {
        format!(r#"<draw:frame text:anchor-type="{anchor}"><draw:object xlink:href="./Object {object}"/></draw:frame>"#)
    }

    fn formula_blocks(doc: &InternalDocument) -> Vec<(&'static str, &str)> {
        use crate::types::internal::ElementKind;
        doc.elements
            .iter()
            .filter_map(|element| {
                let kind = match element.kind {
                    ElementKind::Heading { .. } => "heading",
                    ElementKind::Paragraph => "paragraph",
                    ElementKind::Formula => "formula",
                    ElementKind::ListItem { .. } => "list_item",
                    _ => return None,
                };
                Some((kind, element.text.as_str()))
            })
            .collect()
    }

    fn math_spans(doc: &InternalDocument) -> Vec<&str> {
        doc.elements
            .iter()
            .flat_map(|element| {
                element
                    .annotations
                    .iter()
                    .filter(|annotation| annotation.kind.math_display() == Some(false))
                    .map(|annotation| {
                        element
                            .text
                            .get(annotation.start as usize..annotation.end as usize)
                            .expect("a math annotation on char boundaries")
                    })
            })
            .collect()
    }

    fn recorded_latex(doc: &InternalDocument) -> Vec<&str> {
        doc.recorded_formulas
            .iter()
            .map(|formula| formula.latex.as_str())
            .collect()
    }

    #[test]
    fn test_inline_formula_stays_in_its_sentence() {
        let doc = extract_formula_odt(&format!(
            r#"<text:p>For a right triangle, {} holds.</text:p><text:p>{}</text:p>"#,
            formula_frame("as-char", 1),
            formula_frame("as-char", 2),
        ));

        assert_eq!(
            formula_blocks(&doc),
            [("paragraph", "For a right triangle, $a^{2}$ holds."), ("formula", "y")]
        );
        assert_eq!(math_spans(&doc), ["$a^{2}$"]);
        assert_eq!(recorded_latex(&doc), ["a^{2}"]);
        let markdown = crate::rendering::render_markdown(&doc);
        assert!(markdown.contains("For a right triangle, $a^{2}$ holds."), "{markdown}");
        assert!(markdown.contains("\n$$\ny\n$$"), "{markdown}");
        assert!(!markdown.contains("```math"), "{markdown}");
    }

    #[test]
    fn test_only_as_char_formulas_stay_in_the_sentence() {
        for anchor in ["paragraph", "char", "frame", "page"] {
            let doc = extract_formula_odt(&format!(r#"<text:p>Let {} be.</text:p>"#, formula_frame(anchor, 2)));
            assert_eq!(
                formula_blocks(&doc),
                [("formula", "y"), ("paragraph", "Let  be.")],
                "{anchor}"
            );
            assert!(doc.recorded_formulas.is_empty(), "{anchor}");
        }
    }

    #[test]
    fn test_several_inline_formulas_keep_their_places_in_spans_and_links() {
        let doc = extract_formula_odt(&format!(
            r#"<text:p>  <text:span text:style-name="B">Both {} and</text:span> {}, also <text:a xlink:href="https://example.com">{}</text:a>.</text:p>"#,
            formula_frame("as-char", 1),
            formula_frame("as-char", 2),
            formula_frame("as-char", 1),
        ));

        assert_eq!(
            formula_blocks(&doc),
            [("paragraph", "Both $a^{2}$ and $y$, also $a^{2}$.")]
        );
        assert_eq!(math_spans(&doc), ["$a^{2}$", "$y$", "$a^{2}$"]);
        assert_eq!(recorded_latex(&doc), ["a^{2}", "y", "a^{2}"]);
    }

    #[test]
    fn test_formula_outside_the_sentence_stays_a_block() {
        let in_note = extract_formula_odt(&format!(
            r#"<text:p>See<text:note text:id="n1" text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>where {} is small</text:p></text:note-body></text:note>.</text:p>"#,
            formula_frame("as-char", 2),
        ));
        assert_eq!(formula_blocks(&in_note)[0], ("formula", "y"));
        assert!(math_spans(&in_note).is_empty());
        assert!(in_note.recorded_formulas.is_empty());

        let in_caption = extract_formula_odt(&format!(
            r#"<text:p>Figure <draw:frame text:anchor-type="as-char"><draw:text-box><text:p>where {} is small</text:p></draw:text-box></draw:frame> here.</text:p>"#,
            formula_frame("as-char", 2),
        ));
        assert_eq!(
            formula_blocks(&in_caption),
            [("paragraph", "Figure  here."), ("paragraph", "where $y$ is small")]
        );
        assert_eq!(recorded_latex(&in_caption), ["y"]);

        let in_list = extract_formula_odt(&format!(
            r#"<text:list><text:list-item><text:p>Item {} here</text:p></text:list-item></text:list>"#,
            formula_frame("as-char", 2),
        ));
        assert_eq!(
            formula_blocks(&in_list),
            [("list_item", "Item  here"), ("formula", "y")]
        );
    }

    #[test]
    fn test_formula_in_a_heading_sentence_stays_inline_and_others_follow_it() {
        let doc = extract_formula_odt(&format!(
            r#"<text:h text:outline-level="2">Solving {} for x</text:h><text:h text:outline-level="2">{}</text:h>
            <text:h text:outline-level="2">Area {}</text:h>"#,
            formula_frame("as-char", 1),
            formula_frame("as-char", 2),
            formula_frame("paragraph", 2),
        ));
        assert_eq!(
            formula_blocks(&doc),
            [
                ("heading", "Solving $a^{2}$ for x"),
                ("formula", "y"),
                ("heading", "Area"),
                ("formula", "y")
            ]
        );
        assert_eq!(math_spans(&doc), ["$a^{2}$"]);
        assert_eq!(recorded_latex(&doc), ["a^{2}"]);
    }

    #[test]
    fn test_formula_in_a_heading_note_or_comment_is_left_out_with_it() {
        let doc = extract_formula_odt(&format!(
            r#"<text:h text:outline-level="1">Area<text:note text:id="n1" text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>where {} is small</text:p></text:note-body></text:note></text:h>
            <text:h text:outline-level="1">Base<office:annotation><text:p>see {}</text:p></office:annotation></text:h>"#,
            formula_frame("as-char", 1),
            formula_frame("as-char", 2),
        ));
        assert_eq!(formula_blocks(&doc), [("heading", "Area"), ("heading", "Base")]);
        assert!(doc.recorded_formulas.is_empty());
    }

    #[test]
    fn test_cached_field_text_is_not_text_beside_a_formula() {
        let doc = extract_formula_odt(&format!(
            r#"<text:p><text:page-number>3</text:page-number>{}<text:page-count>9</text:page-count></text:p>"#,
            formula_frame("as-char", 2),
        ));
        assert_eq!(formula_blocks(&doc), [("formula", "y")]);
        assert!(math_spans(&doc).is_empty());
        assert!(doc.recorded_formulas.is_empty());
    }

    #[test]
    fn test_numbered_equation_stays_a_block() {
        let numbered = extract_formula_odt(&format!(
            r#"<text:p><text:tab/>{}<text:tab/>(<text:sequence text:ref-name="refText0" text:name="Text" text:formula="ooow:Text+1" style:num-format="1">1</text:sequence>)</text:p>"#,
            formula_frame("as-char", 2),
        ));
        assert_eq!(formula_blocks(&numbered), [("formula", "y"), ("paragraph", "(1)")]);
        assert!(numbered.recorded_formulas.is_empty());

        for label in ["(1)", "(2.3)", "[4]"] {
            let plain = extract_formula_odt(&format!(r#"<text:p>{} {label}</text:p>"#, formula_frame("as-char", 2)));
            assert_eq!(
                formula_blocks(&plain),
                [("formula", "y"), ("paragraph", label)],
                "{label}"
            );
        }

        let sentence = extract_formula_odt(&format!(r#"<text:p>{} (1a)</text:p>"#, formula_frame("as-char", 2)));
        assert_eq!(formula_blocks(&sentence), [("paragraph", "$y$ (1a)")]);
    }

    #[test]
    fn test_display_formula_keeps_the_punctuation_typed_after_it() {
        for tail in [".", ",", ", (1)"] {
            let doc = extract_formula_odt(&format!(r#"<text:p>{}{tail}</text:p>"#, formula_frame("as-char", 2)));
            assert_eq!(formula_blocks(&doc), [("formula", "y"), ("paragraph", tail)], "{tail}");
            assert!(doc.recorded_formulas.is_empty(), "{tail}");
        }
    }

    #[test]
    fn test_punctuation_between_formulas_keeps_them_inline() {
        for separator in [",", ";", ":"] {
            let doc = extract_formula_odt(&format!(
                "<text:p>{}{separator} {}</text:p>",
                formula_frame("as-char", 1),
                formula_frame("as-char", 2)
            ));
            assert_eq!(math_spans(&doc), ["$a^{2}$", "$y$"], "{separator}");
        }
    }

    /// `collect_inline_run` fails a line nested past the depth cap; the own-line walk must stop there too, not
    /// walk every level first (an ancestor scan per text node ran quadratic here).
    #[test]
    fn test_line_nested_past_the_depth_cap_fails_fast() {
        // A small cap keeps the walk within a test thread's stack.
        let limits = crate::extractors::security::SecurityLimits {
            max_nesting_depth: 16,
            max_xml_depth: 16,
            ..Default::default()
        };
        let xml = format!(
            r#"<text:p xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">{}1{}</text:p>"#,
            "<text:span>".repeat(40),
            "</text:span>".repeat(40),
        );
        let content = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text>{xml}</office:text></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content)]);
        let Err(error) = build_internal_document(&mut package, &mut SecurityBudget::from_limits(&limits), true, true)
        else {
            panic!("nested past the cap");
        };
        assert!(error.to_string().contains("Nesting too deep"), "{error}");
    }

    #[test]
    fn test_page_anchored_text_box_paragraph_keeps_its_inline_formula() {
        let doc = extract_formula_odt(&format!(
            r#"<draw:frame text:anchor-type="page"><draw:text-box><text:p>where {} is small</text:p></draw:text-box></draw:frame>"#,
            formula_frame("as-char", 2),
        ));
        assert_eq!(formula_blocks(&doc), [("paragraph", "where $y$ is small")]);
    }

    #[test]
    fn test_block_formula_is_trimmed() {
        let doc = extract_formula_odt(&format!(
            r#"<text:p>{}</text:p><text:p>Angle {} here.</text:p>"#,
            formula_frame("as-char", 4),
            formula_frame("as-char", 4),
        ));
        assert_eq!(
            formula_blocks(&doc),
            [("formula", "\\alpha"), ("paragraph", "Angle $\\alpha$ here.")]
        );
    }

    #[test]
    fn test_blank_formula_adds_nothing() {
        use crate::types::internal::ElementKind;
        // LibreOffice writes a replacement image beside each formula object, outside Pictures/. ~keep
        let blank = concat!(
            r#"<draw:frame text:anchor-type="as-char"><draw:object xlink:href="./Object 3"/>"#,
            r#"<draw:image xlink:href="./ObjectReplacements/Object 3"/></draw:frame>"#
        );
        let doc = extract_formula_odt(&format!(
            r#"<text:p>Let {blank} be.</text:p><text:p>{blank}</text:p>
            <text:h text:outline-level="1">Title {blank}</text:h>"#
        ));
        assert_eq!(formula_blocks(&doc), [("paragraph", "Let  be."), ("heading", "Title")]);
        assert!(math_spans(&doc).is_empty());
        assert!(doc.recorded_formulas.is_empty());
        let kinds: Vec<_> = doc.elements.iter().map(|element| &element.kind).collect();
        assert!(
            !kinds.iter().any(|kind| matches!(kind, ElementKind::Image { .. })),
            "{kinds:?}"
        );
        assert!(odt_warnings(&doc).is_empty(), "{:?}", odt_warnings(&doc));
    }

    #[test]
    fn test_extract_node_text_simple() {
        let xml = r#"<p xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">Hello world</p>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        let node = doc.root_element();

        let result = extract_node_text(node);
        assert!(result.is_some());
        assert!(!result.unwrap().is_empty());
    }

    /// #118: `odt_note_label` must default to "footnote" and only report
    /// "endnote" when `text:note-class="endnote"` is present. This is only
    /// observable at the unit level — by the time a public `ExtractedDocument`
    /// is built, the footnote/endnote anchor key has been resolved into a
    /// node index and the "fn"/"en" prefix is no longer visible on the wire.
    #[test]
    fn test_odt_note_label_distinguishes_footnote_and_endnote() {
        const NS: &str = r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0""#;

        let endnote_xml = format!(r#"<note {NS} text:note-class="endnote"/>"#);
        let endnote_doc = roxmltree::Document::parse(&endnote_xml).unwrap();
        assert_eq!(odt_note_label(endnote_doc.root_element()), "endnote");

        let footnote_xml = format!(r#"<note {NS} text:note-class="footnote"/>"#);
        let footnote_doc = roxmltree::Document::parse(&footnote_xml).unwrap();
        assert_eq!(odt_note_label(footnote_doc.root_element()), "footnote");

        let no_class_xml = "<note/>";
        let no_class_doc = roxmltree::Document::parse(no_class_xml).unwrap();
        assert_eq!(
            odt_note_label(no_class_doc.root_element()),
            "footnote",
            "an absent text:note-class must default to footnote per the ODF spec"
        );
    }

    /// #118: footnote and endnote anchor keys must use different prefixes
    /// ("fn"/"en") so a `FootnoteRef`/`FootnoteDefinition` pair for an
    /// endnote can never collide with, or be confused for, a footnote's.
    #[tokio::test]
    async fn test_odt_footnote_and_endnote_keys_use_distinct_prefixes() {
        use std::io::Write;

        let content_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
    xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:text>
      <text:p>Body<text:note text:note-class="footnote" text:id="ftn1">
        <text:note-citation>1</text:note-citation>
        <text:note-body><text:p>a footnote</text:p></text:note-body>
      </text:note><text:note text:note-class="endnote" text:id="ftn1">
        <text:note-citation>i</text:note-citation>
        <text:note-body><text:p>an endnote</text:p></text:note-body>
      </text:note></text:p>
    </office:text>
  </office:body>
</office:document-content>"#;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all("application/vnd.oasis.opendocument.text".as_bytes())
                .unwrap();
            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("content.xml", deflated).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            zip.finish().unwrap();
        }

        let mut package = open_package(buf);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        use crate::types::internal::ElementKind;

        let footnote_def_anchor = doc
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::FootnoteDefinition) && e.text == "a footnote")
            .and_then(|e| e.anchor.clone())
            .expect("expected a footnote definition anchored to 'a footnote'");
        let endnote_def_anchor = doc
            .elements
            .iter()
            .find(|e| matches!(e.kind, ElementKind::FootnoteDefinition) && e.text == "an endnote")
            .and_then(|e| e.anchor.clone())
            .expect("expected an endnote definition anchored to 'an endnote'");

        assert!(
            footnote_def_anchor.starts_with("fn"),
            "footnote anchor key should use the 'fn' prefix, got {footnote_def_anchor:?}"
        );
        assert!(
            endnote_def_anchor.starts_with("en"),
            "endnote anchor key should use the 'en' prefix, got {endnote_def_anchor:?}"
        );
        assert_ne!(
            footnote_def_anchor, endnote_def_anchor,
            "a footnote and an endnote sharing the same text:id must not collide on anchor key"
        );
    }

    /// Helper to load test ODT, extract with document structure, and return the structure.
    async fn extract_odt_with_structure(filename: &str) -> Option<crate::types::document_structure::DocumentStructure> {
        let test_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents/odt")
            .join(filename);
        if !test_file.exists() {
            return None;
        }
        let content = std::fs::read(&test_file).expect("Failed to read test ODT");
        let extractor = OdtExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let result = extractor
            .extract_content(&content, "application/vnd.oasis.opendocument.text", &config)
            .await
            .expect("ODT extraction failed");
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
        result.document
    }

    #[tokio::test]
    async fn test_odt_footnote_extraction() {
        let doc = extract_odt_with_structure("footnote.odt").await;
        let Some(doc) = doc else { return };
        let has_footnote = doc.nodes.iter().any(|n| {
            matches!(
                n.content,
                crate::types::document_structure::NodeContent::Footnote { .. }
            )
        });
        assert!(
            has_footnote,
            "Footnote ODT should produce Footnote nodes in document structure"
        );
    }

    #[tokio::test]
    async fn test_odt_header_extraction() {
        let doc = extract_odt_with_structure("headers.odt").await;
        let Some(doc) = doc else { return };
        let has_heading = doc.nodes.iter().any(|n| {
            matches!(
                n.content,
                crate::types::document_structure::NodeContent::Group {
                    heading_level: Some(_),
                    ..
                }
            )
        });
        assert!(
            has_heading,
            "Headers ODT should produce Group nodes with heading_level in document structure"
        );
    }

    #[tokio::test]
    async fn test_odt_image_extraction() {
        let doc = extract_odt_with_structure("imageWithCaption.odt").await;
        let Some(doc) = doc else { return };
        let has_image = doc
            .nodes
            .iter()
            .any(|n| matches!(n.content, crate::types::document_structure::NodeContent::Image { .. }));
        assert!(has_image, "Image ODT should produce Image nodes in document structure");
    }

    #[tokio::test]
    async fn test_odt_bold_annotations() {
        let doc = extract_odt_with_structure("bold.odt").await;
        let Some(doc) = doc else { return };
        let has_bold = doc.nodes.iter().any(|n| {
            n.annotations
                .iter()
                .any(|a| matches!(a.kind, crate::types::document_structure::AnnotationKind::Bold))
        });
        assert!(
            has_bold,
            "Bold ODT should produce Bold annotations in document structure"
        );
    }

    #[tokio::test]
    async fn test_odt_italic_annotations() {
        let doc = extract_odt_with_structure("italic.odt").await;
        let Some(doc) = doc else { return };
        let has_italic = doc.nodes.iter().any(|n| {
            n.annotations
                .iter()
                .any(|a| matches!(a.kind, crate::types::document_structure::AnnotationKind::Italic))
        });
        assert!(
            has_italic,
            "Italic ODT should produce Italic annotations in document structure"
        );
    }

    #[tokio::test]
    async fn test_odt_underline_annotations() {
        let doc = extract_odt_with_structure("strikeout.odt").await;
        let Some(doc) = doc else { return };
        let has_strikethrough = doc.nodes.iter().any(|n| {
            n.annotations
                .iter()
                .any(|a| matches!(a.kind, crate::types::document_structure::AnnotationKind::Strikethrough))
        });
        assert!(
            has_strikethrough,
            "Strikeout ODT should produce Strikethrough annotations"
        );
    }

    /// Build an in-memory ODT ZIP archive from named text members, always
    /// including `mimetype` and `content.xml`.
    fn build_odt_zip(text_files: &[(&str, &str)]) -> Package<Cursor<Vec<u8>>> {
        use std::io::Write;

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/vnd.oasis.opendocument.text").unwrap();

            for (name, content) in text_files {
                let deflated =
                    zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
                zip.start_file(*name, deflated).unwrap();
                zip.write_all(content.as_bytes()).unwrap();
            }
            zip.finish().unwrap();
        }
        open_package(buf)
    }

    const CONTENT_XML_NAMESPACES: &str = r#"xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
        xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
        xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
        xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
        xmlns:xlink="http://www.w3.org/1999/xlink""#;

    fn odt_warnings(doc: &InternalDocument) -> Vec<String> {
        doc.processing_warnings
            .iter()
            .filter(|w| w.source == ODT_WARNING_SOURCE)
            .map(|w| w.message.to_string())
            .collect()
    }

    /// A footnote reference is attached to the block it follows, so the reference of a note
    /// in the second paragraph must not land on the first.
    #[tokio::test]
    async fn should_place_odt_footnote_references_after_their_own_paragraph() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <text:p>Alpha paragraph.</text:p>
      <text:p>Beta claim<text:note text:id="ftn1" text:note-class="footnote"><text:note-citation>1</text:note-citation><text:note-body><text:p>Note for beta.</text:p></text:note-body></text:note> continues.</text:p>
      <text:p>Gamma paragraph.</text:p>
    </office:text>
  </office:body>
</office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        let mut previous = None;
        let mut cited = None;
        for element in &doc.elements {
            if element.kind == crate::types::internal::ElementKind::FootnoteRef {
                cited = previous.clone();
            } else if element.kind == crate::types::internal::ElementKind::Paragraph {
                previous = Some(element.text.clone());
            }
        }
        let cited = cited.expect("the footnote reference must be present");
        assert!(cited.starts_with("Beta claim"), "reference follows {cited:?}");

        for format in [
            crate::core::config::OutputFormat::Markdown,
            crate::core::config::OutputFormat::Plain,
            crate::core::config::OutputFormat::Djot,
        ] {
            let out = crate::extraction::derive::derive_extraction_result(doc.clone(), false, format.clone());
            let out = out.formatted_content.unwrap_or(out.content);
            let cited_line = out
                .lines()
                .find(|line| line.starts_with("Beta claim"))
                .expect("beta paragraph");
            assert!(cited_line.ends_with("[^1]"), "{format:?}: {out:?}");
            assert_eq!(out.matches("[^1]").count(), 2, "{format:?}: {out:?}");
            assert!(!out.contains("Alpha paragraph.[^"), "{format:?}: {out:?}");
        }
    }

    /// #171: a `draw:image` referencing a path that was never pre-extracted from
    /// `Pictures/` (a missing member, or a reference outside that directory)
    /// silently degrades to a text placeholder; the caller must be told.
    #[tokio::test]
    async fn should_warn_when_odt_image_reference_is_not_resolved() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <draw:frame>
        <draw:image xlink:href="Pictures/missing.png"/>
      </draw:frame>
    </office:text>
  </office:body>
</office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        let warnings = odt_warnings(&doc);
        assert_eq!(warnings.len(), 1, "expected exactly one odt warning, got {warnings:?}");
        assert!(
            warnings[0].contains("Pictures/missing.png") && warnings[0].contains("could not be resolved"),
            "warning must name the unresolved image reference, got {warnings:?}"
        );
    }

    /// The same reference resolved against a pre-extracted `Pictures/` member
    /// must not warn.
    #[tokio::test]
    async fn should_not_warn_when_odt_image_reference_resolves() {
        use std::io::Write;

        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <draw:frame>
        <draw:image xlink:href="Pictures/present.png"/>
      </draw:frame>
    </office:text>
  </office:body>
</office:document-content>"#
        );

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/vnd.oasis.opendocument.text").unwrap();
            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("content.xml", deflated).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("Pictures/present.png", deflated).unwrap();
            zip.write_all(&[0x89, b'P', b'N', b'G', 0, 0, 0, 0]).unwrap();
            zip.finish().unwrap();
        }
        let mut package = open_package(buf);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        assert!(
            odt_warnings(&doc).is_empty(),
            "a resolvable image reference must not warn, got {:?}",
            odt_warnings(&doc)
        );
    }

    /// Builds an ODT with one deflated PNG-named picture of `payload` bytes referenced once.
    fn odt_with_picture(payload: &[u8]) -> Vec<u8> {
        use std::io::Write;

        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <text:p>Before</text:p>
      <draw:frame><draw:image xlink:href="Pictures/photo.png"/><svg:desc xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0">A photo</svg:desc></draw:frame>
    </office:text>
  </office:body>
</office:document-content>"#
        );
        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/vnd.oasis.opendocument.text").unwrap();
            let deflated =
                zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("content.xml", deflated).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            zip.start_file("Pictures/photo.png", deflated).unwrap();
            zip.write_all(payload).unwrap();
            zip.finish().unwrap();
        }
        buf
    }

    async fn extract_picture_odt(config: &ExtractionConfig) -> crate::types::ExtractedDocument {
        let payload = [0x89, b'P', b'N', b'G', 1, 2, 3, 4].repeat(32);
        crate::core::extractor::extract_bytes(
            &odt_with_picture(&payload),
            "application/vnd.oasis.opendocument.text",
            config,
        )
        .await
        .expect("odt extracts")
    }

    #[tokio::test]
    async fn should_classify_the_pictures_it_extracts() {
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig::default()),
            use_cache: false,
            ..Default::default()
        };

        let document = OdtExtractor::new()
            .extract_content(
                &odt_with_picture(&[0x89, b'P', b'N', b'G', 1, 2, 3, 4]),
                "application/vnd.oasis.opendocument.text",
                &config,
            )
            .await
            .expect("odt extracts");

        // The payload has no readable image header, so no size rule applies to it.
        let kinds: Vec<_> = document
            .images
            .iter()
            .map(|image| (image.image_kind, image.kind_confidence))
            .collect();
        assert_eq!(kinds, [(Some(crate::types::ImageKind::Unknown), Some(0.0))]);
    }

    /// GH#3890: without a request for image data the picture is listed (count, format,
    /// description) but its bytes are not inflated, and Markdown links the package path.
    #[tokio::test]
    async fn should_not_read_picture_bytes_when_image_data_is_not_requested() {
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            use_cache: false,
            ..Default::default()
        };
        let result = extract_picture_odt(&config).await;
        let doc = OdtExtractor::new()
            .extract_content(
                &odt_with_picture(&[0x89, b'P', b'N', b'G', 1, 2, 3, 4]),
                "application/vnd.oasis.opendocument.text",
                &config,
            )
            .await
            .unwrap();
        assert_eq!(doc.images.len(), 1);
        assert!(doc.images[0].data.is_empty());
        assert_eq!(doc.images[0].source_path.as_deref(), Some("Pictures/photo.png"));
        assert!(
            result.content.contains("![A photo](Pictures/photo.png)"),
            "{:?}",
            result.content
        );
    }

    #[test]
    fn should_record_pictures_with_empty_bytes_when_not_loading_data() {
        let payload = [0x89, b'P', b'N', b'G', 1, 2, 3, 4].repeat(32);
        let mut package = open_package(odt_with_picture(&payload));
        let skipped = pre_extract_images(&mut package, false).unwrap();
        let (data, format) = skipped.get("Pictures/photo.png").expect("picture is still listed");
        assert!(data.is_empty());
        assert_eq!(format, "png");
        let loaded = pre_extract_images(&mut package, true).unwrap();
        assert_eq!(loaded["Pictures/photo.png"].0.as_ref(), payload.as_slice());
    }

    #[tokio::test]
    async fn should_read_picture_bytes_when_images_are_extracted() {
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig::default()),
            use_cache: false,
            ..Default::default()
        };
        let result = extract_picture_odt(&config).await;
        let images = result.images;
        assert_eq!(images.len(), 1);
        assert!(!images[0].data.is_empty());
    }

    /// GH#1662: embedded-image OCR reads the same bytes, so it must not be starved.
    #[tokio::test]
    async fn should_read_picture_bytes_when_embedded_image_ocr_is_enabled() {
        let config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig::default()),
            use_cache: false,
            ..Default::default()
        };
        assert!(config.needs_image_data());
        let doc = {
            let mut package = open_package(odt_with_picture(b"\x89PNGxxxxxxxx"));
            let mut budget = SecurityBudget::from_config(&config);
            build_internal_document(&mut package, &mut budget, config.needs_image_data(), true).unwrap()
        };
        assert_eq!(doc.images.len(), 1);
        assert!(!doc.images[0].data.is_empty());
    }

    /// A picture referenced twice is kept once: both elements share the pre-extracted
    /// buffer instead of each copying it, and the bytes are unchanged.
    #[tokio::test]
    async fn should_share_one_buffer_between_frames_that_reference_the_same_picture() {
        use std::io::Write;

        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <draw:frame><draw:image xlink:href="Pictures/shared.png"/></draw:frame>
      <draw:frame><draw:image xlink:href="Pictures/shared.png"/></draw:frame>
    </office:text>
  </office:body>
</office:document-content>"#
        );
        let payload = [0x89, b'P', b'N', b'G', 1, 2, 3, 4];

        let mut buf = Vec::new();
        {
            let mut zip = zip::ZipWriter::new(Cursor::new(&mut buf));
            let stored = zip::write::FileOptions::<()>::default().compression_method(zip::CompressionMethod::Stored);
            zip.start_file("mimetype", stored).unwrap();
            zip.write_all(b"application/vnd.oasis.opendocument.text").unwrap();
            zip.start_file("content.xml", stored).unwrap();
            zip.write_all(content_xml.as_bytes()).unwrap();
            zip.start_file("Pictures/shared.png", stored).unwrap();
            zip.write_all(&payload).unwrap();
            zip.finish().unwrap();
        }
        let mut package = open_package(buf);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        assert_eq!(doc.images.len(), 2);
        assert_eq!(&doc.images[0].data[..], &payload[..]);
        assert_eq!(&doc.images[1].data[..], &payload[..]);
        assert_eq!(
            doc.images[0].data.as_ptr(),
            doc.images[1].data.as_ptr(),
            "both frames must share the one extracted buffer"
        );
    }

    #[test]
    fn a_member_over_the_configured_limit_is_a_security_error() {
        let config = ExtractionConfig {
            security_limits: Some(crate::extractors::security::SecurityLimits {
                max_content_size: 64,
                ..Default::default()
            }),
            ..Default::default()
        };

        let error = extract_odt_sync(
            &odt_with_picture(&[0x89, b'P', b'N', b'G']),
            "application/vnd.oasis.opendocument.text",
            &config,
        )
        .unwrap_err();

        assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
    }

    #[test]
    fn an_oversized_optional_part_is_a_security_error() {
        use crate::extraction::package::test_support::{pad_member, tight_limits};

        let content_xml = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text>
    <text:p>Body</text:p>
    <draw:frame><draw:image xlink:href="Pictures/photo.png"/></draw:frame>
  </office:text></office:body>
</office:document-content>"#
        );
        let odt = build_odt_zip(&[
            ("content.xml", &content_xml),
            ("META-INF/manifest.xml", "<manifest/>"),
            ("meta.xml", "<document-meta/>"),
            ("styles.xml", "<document-styles/>"),
            (
                "Object 1/content.xml",
                r#"<math xmlns="http://www.w3.org/1998/Math/MathML"><mi>x</mi></math>"#,
            ),
            ("Pictures/photo.png", "picture"),
        ])
        .into_archive()
        .into_inner()
        .into_inner();
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig::default()),
            security_limits: Some(tight_limits()),
            ..Default::default()
        };
        let extract = |data: &[u8]| extract_odt_sync(data, "application/vnd.oasis.opendocument.text", &config);
        let intact = extract(&odt).expect("the document reads under the limit");
        assert_eq!(intact.images.len(), 1);

        for part in [
            "META-INF/manifest.xml",
            "meta.xml",
            "styles.xml",
            "Object 1/content.xml",
            "Pictures/photo.png",
        ] {
            let result = extract(&pad_member(&odt, part));
            assert!(
                matches!(result, Err(crate::XbergError::Security { .. })),
                "{part}: {:?}",
                result.map(|document| document.elements.len())
            );
        }
    }

    /// The metadata pass reads `meta.xml` from the archive the body was parsed from.
    #[tokio::test]
    async fn should_read_metadata_from_the_archive_the_body_was_parsed_from() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text><text:p>Body</text:p></office:text></office:body>
</office:document-content>"#
        );
        let meta_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
    xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta><dc:title>Single Pass Title</dc:title></office:meta></office:document-meta>"#;
        let package = build_odt_zip(&[("content.xml", &content_xml), ("meta.xml", meta_xml)]);
        let bytes = package.into_archive().into_inner().into_inner();

        let doc = extract_odt_sync(
            &bytes,
            "application/vnd.oasis.opendocument.text",
            &ExtractionConfig::default(),
        )
        .expect("extraction should succeed");

        assert_eq!(doc.metadata.title.as_deref(), Some("Single Pass Title"));
    }

    /// #171: `styles.xml` present but not parseable as XML must warn instead of
    /// silently returning no headers/footers, which is indistinguishable from a
    /// document that genuinely has none.
    #[tokio::test]
    async fn should_warn_when_odt_styles_xml_is_unparseable() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text><text:p>Body</text:p></office:text></office:body>
</office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml), ("styles.xml", "<not valid xml")]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        let warnings = odt_warnings(&doc);
        assert_eq!(warnings.len(), 1, "expected exactly one odt warning, got {warnings:?}");
        assert!(
            warnings[0].contains("styles.xml could not be parsed as XML"),
            "warning must name the styles.xml parse failure, got {warnings:?}"
        );
    }

    /// A missing `styles.xml` is a normal ODT with no headers/footers, not a
    /// loss, and must not warn.
    #[tokio::test]
    async fn should_not_warn_when_odt_has_no_styles_xml() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text><text:p>Body</text:p></office:text></office:body>
</office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        assert!(
            odt_warnings(&doc).is_empty(),
            "a document with no styles.xml at all must not warn, got {:?}",
            odt_warnings(&doc)
        );
    }

    #[test]
    fn table_header_rows_declare_the_header_row() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <table:table>
        <table:table-header-rows>
          <table:table-row>
            <table:table-cell><text:p>Name</text:p></table:table-cell>
            <table:table-cell><text:p>Ort</text:p></table:table-cell>
          </table:table-row>
        </table:table-header-rows>
        <table:table-row>
          <table:table-cell><text:p>Anna</text:p></table:table-cell>
          <table:table-cell><text:p>Bonn</text:p></table:table-cell>
        </table:table-row>
      </table:table>
      <table:table>
        <table:table-row>
          <table:table-cell><text:p>Ben</text:p></table:table-cell>
          <table:table-cell><text:p>Kiel</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:table-cell><text:p>Cleo</text:p></table:table-cell>
          <table:table-cell><text:p>Jena</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:text>
  </office:body>
</office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");
        let result =
            crate::extraction::derive::derive_extraction_result(doc, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.tables.len(), 2);
        assert_eq!(
            result.tables[0].columns,
            Some(vec!["Name".to_string(), "Ort".to_string()])
        );
        assert_eq!(result.tables[1].columns, None);
        let header_flags: Vec<Vec<bool>> = result
            .document
            .expect("document structure")
            .nodes
            .into_iter()
            .filter_map(|node| match node.content {
                crate::types::NodeContent::Table { grid } => {
                    Some(grid.cells.iter().map(|cell| cell.is_header).collect())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            header_flags,
            [vec![true, true, false, false], vec![false, false, false, false]]
        );
    }

    fn first_table_cells(body: &str) -> Vec<Vec<String>> {
        let content_xml = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:spreadsheet>{body}</office:spreadsheet></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");
        assert_eq!(odt_warnings(&doc), Vec::<String>::new());
        doc.tables[0].cells.clone()
    }

    #[test]
    fn should_keep_values_in_their_columns_beside_repeated_and_covered_cells() {
        let cells = first_table_cells(
            r#"<table:table>
                <table:table-row>
                  <table:table-cell table:number-columns-spanned="2"><text:p>Head</text:p></table:table-cell>
                  <table:covered-table-cell/>
                  <table:table-cell><text:p>C</text:p></table:table-cell>
                </table:table-row>
                <table:table-row>
                  <table:covered-table-cell/>
                  <table:table-cell table:number-columns-repeated="2"><text:p>v</text:p></table:table-cell>
                </table:table-row>
                <table:table-row>
                  <table:table-cell><text:p>x</text:p></table:table-cell>
                  <table:table-cell table:number-columns-repeated="3"/>
                  <table:table-cell><text:p>y</text:p></table:table-cell>
                  <table:table-cell table:number-columns-repeated="16000"/>
                </table:table-row>
              </table:table>"#,
        );
        assert_eq!(
            cells,
            [vec!["Head", "", "C"], vec!["", "v", "v"], vec!["x", "", "", "", "y"],]
        );
    }

    fn element_texts(body: &str) -> Vec<(&'static str, String)> {
        let content_xml = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text>{body}</office:text></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");
        doc.elements
            .iter()
            .filter(|element| !element.text.is_empty() || element.kind.discriminant() == "table")
            .map(|element| (element.kind.discriminant(), element.text.clone()))
            .collect()
    }

    #[test]
    fn should_write_the_text_of_an_anchored_text_box_once() {
        let elements = element_texts(
            r#"<text:p>Before <draw:frame text:anchor-type="paragraph"><svg:title xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0">Alt</svg:title><draw:text-box>
                 <text:p>Caption</text:p>
               </draw:text-box></draw:frame>after</text:p>
               <text:p><text:span><draw:frame><draw:text-box><text:p>In a span</text:p></draw:text-box></draw:frame></text:span></text:p>
               <text:h text:outline-level="1">Head<draw:frame><draw:text-box><text:p>Beside the heading</text:p></draw:text-box></draw:frame></text:h>"#,
        );
        assert_eq!(
            elements,
            [
                ("paragraph", "Before after".to_string()),
                ("paragraph", "Caption".to_string()),
                ("paragraph", "In a span".to_string()),
                ("heading", "Head".to_string()),
                ("paragraph", "Beside the heading".to_string()),
            ]
        );
    }

    #[test]
    fn should_find_frames_in_a_text_box_inside_a_note() {
        let xml = format!(
            r#"<text:p {CONTENT_XML_NAMESPACES}><text:note><text:note-body><text:p><draw:frame><draw:text-box><text:p><draw:frame/></text:p></draw:text-box></draw:frame></text:p></text:note-body></text:note></text:p>"#
        );
        let document = roxmltree::Document::parse(&xml).expect("parses");

        let anchored = anchored_content(document.root_element());

        assert_eq!(anchored.frames.len(), 2);
        assert!(anchored.text_boxes.is_empty());
    }

    #[test]
    fn should_keep_the_target_of_a_linked_frame() {
        let content_xml = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text><text:p><draw:a xlink:href="https://example.com/"><draw:frame><draw:text-box><text:p>Box</text:p></draw:text-box></draw:frame></draw:a></text:p></office:text></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());

        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        let urls: Vec<&str> = doc.uris.iter().map(|uri| uri.url.as_str()).collect();
        assert_eq!(urls, ["https://example.com/"]);
    }

    #[test]
    fn should_not_spend_a_nesting_level_on_indentation_in_a_list_item() {
        let content_xml = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text><text:list><text:list-item><text:list><text:list-item>
                 <text:p>deep</text:p>
               </text:list-item></text:list></text:list-item></text:list></office:text></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let limits = crate::extractors::security::SecurityLimits {
            max_nesting_depth: 1,
            ..Default::default()
        };
        let mut budget = SecurityBudget::from_config(&ExtractionConfig {
            security_limits: Some(limits),
            ..Default::default()
        });

        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        assert!(doc.elements.iter().any(|element| element.text == "deep"));
    }

    #[test]
    fn should_keep_list_headers_and_blocks_inside_list_items() {
        let elements = element_texts(
            r#"<text:list>
                 <text:list-header><text:p>Deliverables:</text:p></text:list-header>
                 <text:list-item><text:p>Report</text:p>
                   <table:table><table:table-row><table:table-cell><text:p>cell</text:p></table:table-cell></table:table-row></table:table>
                   <text:section><text:p>In a section</text:p></text:section>
                 </text:list-item>
               </text:list>"#,
        );
        assert_eq!(
            elements,
            [
                ("paragraph", "Deliverables:".to_string()),
                ("list_item", "Report".to_string()),
                ("table", String::new()),
                ("paragraph", "In a section".to_string()),
            ]
        );
    }

    #[test]
    fn should_read_grouped_and_repeated_rows() {
        let cells = first_table_cells(
            r#"<table:table>
                <table:table-row-group>
                  <table:table-row-group>
                    <table:table-row><table:table-cell><text:p>a</text:p></table:table-cell></table:table-row>
                  </table:table-row-group>
                  <table:table-rows>
                    <table:table-row table:number-rows-repeated="2"><table:table-cell><text:p>b</text:p></table:table-cell></table:table-row>
                  </table:table-rows>
                </table:table-row-group>
                <table:table-row table:number-rows-repeated="1000000"><table:table-cell table:number-columns-repeated="16000"/></table:table-row>
              </table:table>"#,
        );
        assert_eq!(cells, [vec!["a"], vec!["b"], vec!["b"], vec![""]]);
    }

    #[test]
    fn should_charge_repeated_cells_to_the_table_budget() {
        let content_xml = format!(
            r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text><table:table><table:table-row table:number-rows-repeated="1000000"><table:table-cell table:number-columns-repeated="1000000"><text:p>v</text:p></table:table-cell></table:table-row></table:table></office:text></office:body></office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let error = build_internal_document(&mut package, &mut budget, true, true).unwrap_err();
        assert!(matches!(error, crate::XbergError::Security { .. }), "{error:?}");
    }

    /// A repeated *empty* trailing cell (the common case for ODT writers
    /// padding a row to a fixed column count) loses nothing worth naming.
    #[tokio::test]
    async fn should_not_warn_when_odt_table_repeats_an_empty_cell() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body>
    <office:text>
      <table:table>
        <table:table-row>
          <table:table-cell><text:p>Value</text:p></table:table-cell>
          <table:table-cell table:number-columns-repeated="5"/>
        </table:table-row>
      </table:table>
    </office:text>
  </office:body>
</office:document-content>"#
        );
        let mut package = build_odt_zip(&[("content.xml", &content_xml)]);
        let mut budget = SecurityBudget::from_config(&ExtractionConfig::default());
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extraction should succeed");

        assert!(
            odt_warnings(&doc).is_empty(),
            "a repeated empty cell must not warn, got {:?}",
            odt_warnings(&doc)
        );
    }

    /// A space run (`text:s`) and every text node of a span or link reach the
    /// document, in a paragraph, a list item and a table cell alike. Before,
    /// `text:s` was dropped (`a<text:s text:c="3"/>b` read `ab`), and list
    /// items and cells kept only a span's first text node, so everything
    /// after a nested span, space or tab was lost.
    #[test]
    fn test_space_runs_and_nested_spans_are_read_in_paragraphs_lists_and_cells() {
        let content = r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:xlink="http://www.w3.org/1999/xlink">
 <office:body><office:text>
  <text:p>a<text:s text:c="3"/>b and non<text:s/>space</text:p>
  <text:list><text:list-item><text:p><text:span>Bold<text:span>Inner</text:span>After</text:span> tail</text:p></text:list-item></text:list>
  <table:table table:name="T"><table:table-column/>
   <table:table-row><table:table-cell><text:p><text:span>Total<text:s/>amount<text:tab/>due</text:span></text:p></table:table-cell></table:table-row>
   <table:table-row><table:table-cell><text:p>see <text:a xlink:href="https://example.com">the <text:span>docs</text:span> page</text:a> now</text:p></table:table-cell></table:table-row>
  </table:table>
 </office:text></office:body></office:document-content>"#;

        let mut buffer = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buffer));
            writer
                .start_file("content.xml", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut writer, content.as_bytes()).unwrap();
            writer.finish().unwrap();
        }

        let mut package = open_package(buffer);
        let mut budget = SecurityBudget::with_defaults();
        let doc = build_internal_document(&mut package, &mut budget, true, true).expect("extracts");
        let texts: Vec<&str> = doc.elements.iter().map(|e| e.text.as_str()).collect();
        let cells = format!("{:?}", doc.tables);

        assert!(texts.contains(&"a   b and non space"), "space runs dropped: {texts:?}");
        assert!(
            texts.contains(&"BoldInnerAfter tail"),
            "list item lost a nested span: {texts:?}"
        );
        assert!(
            cells.contains(r#""Total amount\tdue""#),
            "cell lost text after a space run: {cells}"
        );
        assert!(
            cells.contains(r#""see the docs page now""#),
            "cell lost text inside a link: {cells}"
        );
    }

    #[test]
    fn test_odf_space_run_reads_text_c_with_a_floor_and_a_cap() {
        const NS: &str = r#"xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0""#;
        for (attribute, expected) in [
            ("", 1),
            (r#"text:c="3""#, 3),
            (r#"text:c="0""#, 1),
            (r#"text:c="-2""#, 1),
            (r#"text:c="x""#, 1),
            (r#"text:c="4294967295""#, MAX_ODF_SPACE_RUN),
        ] {
            let xml = format!("<text:s {NS} {attribute}/>");
            let doc = roxmltree::Document::parse(&xml).unwrap();
            assert_eq!(odf_space_run(doc.root_element()), expected, "for {attribute:?}");
        }
    }

    #[tokio::test]
    async fn odt_header_and_footer_text_renders_only_when_the_content_filter_includes_it() {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text><text:p>Body text</text:p></office:text></office:body>
</office:document-content>"#
        );
        let styles_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles {CONTENT_XML_NAMESPACES}>
  <office:master-styles><style:master-page style:name="Standard">
    <style:header><text:p>Running header</text:p></style:header>
    <style:footer><text:p>Running footer</text:p></style:footer>
  </style:master-page></office:master-styles>
</office:document-styles>"#
        );
        let bytes = build_odt_zip(&[("content.xml", &content_xml), ("styles.xml", &styles_xml)])
            .into_archive()
            .into_inner()
            .into_inner();
        for format in [OutputFormat::Markdown, OutputFormat::Plain] {
            for (headers, footers) in [(true, true), (true, false), (false, true), (false, false)] {
                let config = ExtractionConfig {
                    content_filter: Some(ContentFilterConfig {
                        include_headers: headers,
                        include_footers: footers,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let doc = OdtExtractor::new()
                    .extract_content(&bytes, "application/vnd.oasis.opendocument.text", &config)
                    .await
                    .unwrap();
                let content = crate::extraction::derive::derive_extraction_result(doc, false, format.clone()).content;
                assert!(content.contains("Body text"), "{content}");
                assert_eq!(content.contains("Running header"), headers, "{format:?} {content}");
                assert_eq!(content.contains("Running footer"), footers, "{format:?} {content}");
                if let Some(at) = content.find("Running header") {
                    assert!(at > content.find("Body text").unwrap(), "{content}");
                }
            }
        }
    }

    #[test]
    fn should_leave_a_comment_body_out_of_text_past_the_nesting_limit() {
        let depth = MAX_NODE_TEXT_NESTING + 1;
        let xml = format!(
            r#"<p xmlns="urn:text" xmlns:office="urn:office">{}Body<office:annotation><p>Reviewer note</p></office:annotation> tail{}</p>"#,
            "<span>".repeat(depth),
            "</span>".repeat(depth),
        );
        let document = roxmltree::Document::parse(&xml).expect("valid XML");

        let text = extract_node_text(document.root_element());

        assert_eq!(text.as_deref(), Some("Body tail"));
    }

    #[tokio::test]
    async fn should_follow_include_comments_for_annotations() {
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text><text:p>Body<office:annotation><text:p>Reviewer note</text:p></office:annotation></text:p></office:text></office:body>
</office:document-content>"#
        );
        let bytes = build_odt_zip(&[("content.xml", &content_xml)])
            .into_archive()
            .into_inner()
            .into_inner();
        for (include_comments, expected) in [(true, 1), (false, 0)] {
            let config = ExtractionConfig {
                content_filter: Some(crate::core::config::ContentFilterConfig {
                    include_comments,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let doc = OdtExtractor::new()
                .extract_content(&bytes, "application/vnd.oasis.opendocument.text", &config)
                .await
                .expect("ODT extraction should succeed");

            let comments = doc
                .elements
                .iter()
                .filter(|element| element.text == "Reviewer note")
                .count();
            assert_eq!(comments, expected, "include_comments={include_comments}");
            assert!(doc.elements.iter().any(|element| element.text == "Body"));
        }
    }

    #[tokio::test]
    async fn should_mark_a_header_row_only_when_the_table_declares_one() {
        let row = |text: &str| {
            format!("<table:table-row><table:table-cell><text:p>{text}</text:p></table:table-cell></table:table-row>")
        };
        let content_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content {CONTENT_XML_NAMESPACES}>
  <office:body><office:text><table:table><table:table-header-rows>{}</table:table-header-rows>{}</table:table><table:table>{}{}</table:table></office:text></office:body>
</office:document-content>"#,
            row("Name"),
            row("Anna"),
            row("Ben"),
            row("Cleo"),
        );
        let bytes = build_odt_zip(&[("content.xml", &content_xml)])
            .into_archive()
            .into_inner()
            .into_inner();

        let doc = OdtExtractor::new()
            .extract_content(
                &bytes,
                "application/vnd.oasis.opendocument.text",
                &ExtractionConfig::default(),
            )
            .await
            .expect("ODT extraction should succeed");

        assert_eq!(
            doc.tables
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
            let content_xml = format!(
                r#"<office:document-content {CONTENT_XML_NAMESPACES}><office:body><office:text/></office:body></office:document-content>"#
            );
            let bytes = build_odt_zip(&[("content.xml", &content_xml), ("meta.xml", &meta_xml)])
                .into_archive()
                .into_inner()
                .into_inner();
            let document = OdtExtractor::new()
                .extract_content(
                    &bytes,
                    "application/vnd.oasis.opendocument.text",
                    &ExtractionConfig::default(),
                )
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

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::ImageKind;

        let odt = odt_with_picture(&classification_fixture::png());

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
            let document = OdtExtractor::new()
                .extract_content(&odt, "application/vnd.oasis.opendocument.text", &config)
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

    #[test]
    fn metadata_of_a_flat_document_is_not_read_from_its_body() {
        let flat = b"<document><meta><title>T</title></meta><body><creator>Reviewer</creator></body></document>";

        assert_eq!(
            without_body(flat).as_ref(),
            b"<document><meta><title>T</title></meta></document>"
        );
    }
}

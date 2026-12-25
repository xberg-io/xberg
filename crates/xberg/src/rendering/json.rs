//! JSON tree renderer for `InternalDocument`.
//!
//! Produces a heading-driven tree where headings create nested sections.
//! The output is a JSON object with a `title` (optional) and `body` array
//! of typed nodes. Every non-container [`ElementKind`] maps to a node whose
//! `type` tag is that kind's [`ElementKind::discriminant`] string, so no body
//! content is silently discarded.
//!
//! Lists and blockquotes nest: a list item carries the content that belongs to it
//! in its `body`. A heading inside a list or blockquote is a `heading` node there
//! and opens no section.
//!
//! Inline formatting and links are listed beside the string they apply to, as
//! `annotations` whose `start` and `end` are UTF-8 byte offsets into that string.

use serde::Serialize;

use crate::types::annotations::PdfAnnotation;
use crate::types::document_structure::TextAnnotation;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::tables::TableCellAnnotation;

use super::common::{
    FootnoteCollector, get_admonition_kind, get_admonition_title, get_language, image_ocr_text, is_body_element,
    is_container_end, parse_metadata_entries, valid_math_annotation,
};
use super::table_math::validated_annotations;

/// Deepest list/blockquote nesting that the tree reproduces; content nested further
/// stays in the innermost open container. Keeps the output shallow enough to serialize
/// recursively and to parse with the default limit of common JSON parsers.
const MAX_CONTAINER_DEPTH: usize = 24;

/// Top-level JSON document.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Serialize)]
pub struct JsonDocument {
    /// Document title, if found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Inline formatting and links of `title`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub title_annotations: Vec<TextAnnotation>,
    /// Body content nodes.
    pub body: Vec<JsonNode>,
    /// PDF annotations extracted from the document (issue #63), if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<Vec<PdfAnnotation>>,
}

/// A node in the JSON document tree.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Serialize)]
#[serde(tag = "type")]
pub enum JsonNode {
    /// A heading-delimited section containing nested content.
    #[serde(rename = "section")]
    Section {
        heading: String,
        level: u8,
        body: Vec<JsonNode>,
        /// Inline formatting and links of `heading`.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A heading inside a list or blockquote, where no section can open.
    #[serde(rename = "heading")]
    Heading {
        text: String,
        level: u8,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A text paragraph.
    #[serde(rename = "paragraph")]
    Paragraph {
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A table with headers and rows.
    #[serde(rename = "table")]
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        /// Inline formatting and links inside cells. `row` counts the header row, when
        /// `headers` is not empty, as row 0.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        cell_annotations: Vec<TableCellAnnotation>,
    },
    /// A code block with optional language.
    #[serde(rename = "code")]
    Code {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A mathematical formula.
    #[serde(rename = "formula")]
    Formula {
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// An ordered or unordered list.
    #[serde(rename = "list")]
    List { ordered: bool, items: Vec<JsonListItem> },
    /// An image reference.
    #[serde(rename = "image")]
    Image {
        #[serde(skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        src: Option<String>,
        /// The text OCR read in the image.
        #[serde(skip_serializing_if = "Option::is_none")]
        ocr_text: Option<String>,
    },
    /// A blockquote containing nested content.
    #[serde(rename = "blockquote")]
    Blockquote { body: Vec<JsonNode> },
    /// A page break marker.
    #[serde(rename = "page_break")]
    PageBreak {
        #[serde(skip_serializing_if = "Option::is_none")]
        page: Option<u32>,
    },
    /// A footnote reference marker occurring in body text.
    #[serde(rename = "footnote_ref")]
    FootnoteRef {
        /// Sequential footnote number, matching the `[^n]` markers other renderers emit.
        #[serde(skip_serializing_if = "Option::is_none")]
        number: Option<u32>,
        /// Anchor key linking this reference to its definition.
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// A footnote definition.
    #[serde(rename = "footnote_definition")]
    FootnoteDefinition {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A reviewer/editor comment reference marker occurring in body text (e.g.
    /// DOCX comments). Distinct from `FootnoteRef` (xberg-io/xberg#300).
    #[serde(rename = "comment_ref")]
    CommentRef {
        /// Anchor key linking this reference to its definition.
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// A reviewer/editor comment definition (the comment body). Distinct from
    /// `FootnoteDefinition` (xberg-io/xberg#300).
    #[serde(rename = "comment_definition")]
    CommentDefinition {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A citation or bibliographic reference.
    #[serde(rename = "citation")]
    Citation {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A presentation slide marker with an optional title.
    #[serde(rename = "slide")]
    Slide {
        number: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A definition-list term.
    #[serde(rename = "definition_term")]
    DefinitionTerm {
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A definition-list description.
    #[serde(rename = "definition_description")]
    DefinitionDescription {
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// An admonition / callout (note, warning, tip, …).
    #[serde(rename = "admonition")]
    Admonition {
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A raw block preserved verbatim.
    #[serde(rename = "raw_block")]
    RawBlock {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
    /// A structured metadata block (frontmatter, email headers).
    #[serde(rename = "metadata_block")]
    MetadataBlock {
        entries: Vec<JsonMetadataEntry>,
        /// Raw block text, present only when no `key: value` entries could be parsed.
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<TextAnnotation>,
    },
}

/// One item of a [`JsonNode::List`].
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Default, Serialize)]
pub struct JsonListItem {
    /// The item's own text.
    pub text: String,
    /// Inline formatting and links of `text`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub annotations: Vec<TextAnnotation>,
    /// Content that follows the text inside this item, such as a nested list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub body: Vec<JsonNode>,
}

/// A single `key: value` pair inside a [`JsonNode::MetadataBlock`].
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Serialize)]
pub struct JsonMetadataEntry {
    pub key: String,
    pub value: String,
}

/// An open section on the stack, accumulating child nodes.
struct OpenSection {
    heading: String,
    annotations: Vec<TextAnnotation>,
    level: u8,
    body: Vec<JsonNode>,
}

/// A list or blockquote whose end marker has not been reached yet.
enum Container {
    List { ordered: bool, items: Vec<JsonListItem> },
    Quote { body: Vec<JsonNode> },
}

impl Container {
    /// Add a node that is not a list item. In a list it belongs to the latest item.
    fn push(&mut self, node: JsonNode) {
        match self {
            Self::Quote { body } => body.push(node),
            Self::List { items, .. } => match items.last_mut() {
                Some(item) => item.body.push(node),
                None => items.push(JsonListItem {
                    body: vec![node],
                    ..JsonListItem::default()
                }),
            },
        }
    }

    fn into_node(self) -> JsonNode {
        match self {
            Self::List { ordered, items } => JsonNode::List { ordered, items },
            Self::Quote { body } => JsonNode::Blockquote { body },
        }
    }
}

/// Render an `InternalDocument` as a JSON tree string.
///
/// Walks the flat element list and builds a heading-driven section tree.
/// Returns a JSON string (always valid JSON).
#[cfg_attr(alef, alef(skip))]
pub fn render_json(doc: &InternalDocument) -> String {
    let json_doc = build_json_document(doc);
    serde_json::to_string(&json_doc).unwrap_or_else(|e| {
        tracing::error!(error = %e, "failed to serialize JSON document");
        r#"{"body":[]}"#.to_string()
    })
}

/// Accumulates the JSON section tree while walking `doc.elements`, holding all of the
/// mutable state a single pass over the element list threads through: the in-progress
/// title, the stack of open headings, the finished root-level nodes, and the stack of
/// open lists and blockquotes.
struct TreeBuilder {
    title: Option<String>,
    title_annotations: Vec<TextAnnotation>,
    section_stack: Vec<OpenSection>,
    root_body: Vec<JsonNode>,
    /// Open lists and blockquotes, innermost last, all inside the innermost section.
    containers: Vec<Container>,
    /// Container starts past [`MAX_CONTAINER_DEPTH`] whose end markers are still due.
    flattened: usize,
}

impl TreeBuilder {
    fn new() -> Self {
        Self {
            title: None,
            title_annotations: Vec::new(),
            section_stack: Vec::new(),
            root_body: Vec::new(),
            containers: Vec::new(),
            flattened: 0,
        }
    }

    /// Push a node to the current target: the innermost open list or blockquote,
    /// else the innermost open section, else the root body.
    fn push(&mut self, node: JsonNode) {
        if let Some(container) = self.containers.last_mut() {
            container.push(node);
        } else if let Some(section) = self.section_stack.last_mut() {
            section.body.push(node);
        } else {
            self.root_body.push(node);
        }
    }

    fn open_container(&mut self, container: Container) {
        if self.containers.len() < MAX_CONTAINER_DEPTH {
            self.containers.push(container);
        } else {
            self.flattened += 1;
        }
    }

    fn close_innermost_container(&mut self) {
        if let Some(container) = self.containers.pop() {
            self.push(container.into_node());
        }
    }

    /// Close all open sections whose level >= `target_level`.
    fn close_sections_to_level(&mut self, target_level: u8) {
        close_sections_to_level(&mut self.section_stack, &mut self.root_body, target_level);
    }

    /// Handle a `ListEnd`/`QuoteEnd`/other container-closing element. A container left
    /// open inside the one that ends is closed with it; an unmatched end is ignored.
    fn close_open_container(&mut self, elem: &InternalElement) {
        let is_list = match elem.kind {
            ElementKind::ListEnd => true,
            ElementKind::QuoteEnd => false,
            _ => return,
        };
        if self.flattened > 0 {
            self.flattened -= 1;
            return;
        }
        let matching = self
            .containers
            .iter()
            .rposition(|container| matches!(container, Container::List { .. }) == is_list);
        if let Some(position) = matching {
            while self.containers.len() > position {
                self.close_innermost_container();
            }
        }
    }

    /// Handle one non-container-end body element, updating the tree accordingly.
    ///
    /// `elem.kind`'s variants are partitioned, without overlap, across
    /// [`Self::handle_structural_element`], [`Self::handle_simple_element`] (which delegates
    /// part of its share to [`Self::handle_simple_text_element`]), and
    /// [`Self::handle_referencing_element`] (which delegates part of its share to
    /// [`Self::handle_footnote_and_metadata_element`]) -- exactly one leaf arm actually acts
    /// on any given element, the rest fall through their own catch-all arm.
    fn handle_body_element(
        &mut self,
        doc: &InternalDocument,
        elem_index: usize,
        elem: &InternalElement,
        footnotes: &FootnoteCollector,
    ) {
        self.handle_structural_element(doc, elem);
        self.handle_simple_element(elem);
        self.handle_referencing_element(doc, elem_index, elem, footnotes);
    }

    /// Open a section for a heading, or add a heading node inside a list or blockquote.
    fn push_heading(&mut self, level: u8, heading: String, annotations: Vec<TextAnnotation>) {
        if self.containers.is_empty() {
            self.close_sections_to_level(level);
            self.section_stack.push(OpenSection {
                heading,
                annotations,
                level,
                body: Vec::new(),
            });
        } else {
            self.push(JsonNode::Heading {
                text: heading,
                level,
                annotations,
            });
        }
    }

    /// Handle the elements that directly shape the section/list/blockquote nesting state:
    /// `Title`, `Heading`, `Paragraph`, `ListStart`, `ListItem`, and `QuoteStart`.
    fn handle_structural_element(&mut self, doc: &InternalDocument, elem: &InternalElement) {
        match elem.kind {
            ElementKind::Title if self.title.is_none() && !elem.text.is_empty() => {
                self.title = Some(elem.text.clone());
                self.title_annotations = inline_annotations(elem, 0);
            }

            // `title` holds one, so a later title is a top-level heading, as other renderers write it.
            ElementKind::Title if !elem.text.is_empty() => {
                self.push_heading(1, elem.text.clone(), inline_annotations(elem, 0));
            }

            ElementKind::Heading { level } => {
                let heading =
                    crate::rendering::common::heading_text_with_attributes(&doc.source_format, elem).into_owned();
                let annotations = inline_annotations(elem, source_label_prefix_len(elem));
                self.push_heading(level, heading, annotations);
            }

            ElementKind::Paragraph => {
                if elem.text.is_empty() {
                    return;
                }
                let node = JsonNode::Paragraph {
                    text: elem.text.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::ListStart { ordered } => {
                self.open_container(Container::List {
                    ordered,
                    items: Vec::new(),
                });
            }

            ElementKind::ListItem { ordered } => {
                // A JSON list item has no separate marker field, so a literal source label
                // (e.g. "B.", "(a)") is prefixed onto the item text, as the text-based
                // renderers do.
                let item = JsonListItem {
                    text: elem.text_with_source_label().into_owned(),
                    annotations: inline_annotations(elem, source_label_prefix_len(elem)),
                    body: Vec::new(),
                };
                if let Some(Container::List { items, .. }) = self.containers.last_mut() {
                    items.push(item);
                } else {
                    self.push(JsonNode::List {
                        ordered,
                        items: vec![item],
                    });
                }
            }

            ElementKind::QuoteStart => {
                self.open_container(Container::Quote { body: Vec::new() });
            }

            _ => {}
        }
    }

    /// Handle the elements whose `JsonNode` needs nothing beyond the element itself: `Code`,
    /// `Formula`, `OcrText`, `PageBreak`, and `CommentRef`.
    fn handle_simple_element(&mut self, elem: &InternalElement) {
        match elem.kind {
            ElementKind::Code => {
                let language = get_language(elem).map(|s| s.to_string());
                let node = JsonNode::Code {
                    text: elem.text.clone(),
                    language,
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::Formula => {
                let node = JsonNode::Formula {
                    text: elem.text.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::OcrText { .. } if !elem.text.is_empty() => {
                let node = JsonNode::Paragraph {
                    text: elem.text.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::PageBreak => {
                let node = JsonNode::PageBreak { page: elem.page };
                self.push(node);
            }

            ElementKind::CommentRef => {
                // Not tracked by `FootnoteCollector`, so there is no sequential number —
                // the anchor id is the only stable link to the definition.
                let node = JsonNode::CommentRef {
                    id: elem.anchor.clone(),
                };
                self.push(node);
            }

            _ => {}
        }

        self.handle_simple_text_element(elem);
    }

    /// Handle the remaining self-contained elements: `Citation`, `Slide`, `DefinitionTerm`,
    /// `DefinitionDescription`, `Admonition`, and `RawBlock`.
    fn handle_simple_text_element(&mut self, elem: &InternalElement) {
        match elem.kind {
            ElementKind::Citation => {
                let node = JsonNode::Citation {
                    text: elem.text.clone(),
                    id: elem.anchor.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::Slide { number } => {
                let node = JsonNode::Slide {
                    number,
                    title: if elem.text.is_empty() {
                        None
                    } else {
                        Some(elem.text.clone())
                    },
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::DefinitionTerm => {
                let node = JsonNode::DefinitionTerm {
                    text: elem.text.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::DefinitionDescription => {
                let node = JsonNode::DefinitionDescription {
                    text: elem.text.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::Admonition => {
                let node = JsonNode::Admonition {
                    kind: get_admonition_kind(elem).to_string(),
                    title: get_admonition_title(elem).map(|t| t.to_string()),
                    text: elem.text.clone(),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            ElementKind::RawBlock => {
                let node = JsonNode::RawBlock {
                    text: elem.text.clone(),
                    format: get_attribute(elem, "format"),
                    annotations: inline_annotations(elem, 0),
                };
                self.push(node);
            }

            _ => {}
        }
    }

    /// Handle the elements whose `JsonNode` is built from `doc`: `Table` and `Image`.
    fn handle_referencing_element(
        &mut self,
        doc: &InternalDocument,
        elem_index: usize,
        elem: &InternalElement,
        footnotes: &FootnoteCollector,
    ) {
        match elem.kind {
            ElementKind::Table { table_index } => {
                if let Some(table) = doc.tables.get(table_index as usize) {
                    let header_rows = usize::from(table.has_header && !table.cells.is_empty());
                    let (headers, rows) = table.cells.split_at(header_rows);
                    let node = JsonNode::Table {
                        headers: headers.first().cloned().unwrap_or_default(),
                        rows: rows.to_vec(),
                        cell_annotations: validated_annotations(&table.cells, table.cell_annotations.clone()),
                    };
                    self.push(node);
                }
            }

            ElementKind::Image { image_index } => {
                let image = doc.images.get(image_index as usize);
                let alt = image.and_then(|img| img.description.clone());
                let src = image.and_then(|img| {
                    if !img.data.is_empty() {
                        Some(format!("image_{}.{}", image_index, img.format))
                    } else {
                        img.source_path.clone()
                    }
                });
                let ocr_text = image_ocr_text(doc, elem, image_index).map(str::to_owned);
                let node = match ocr_text {
                    Some(text) if doc.ocr_text_only => JsonNode::Paragraph {
                        text,
                        annotations: Vec::new(),
                    },
                    ocr_text => JsonNode::Image { alt, src, ocr_text },
                };
                self.push(node);
            }

            _ => {}
        }

        self.handle_footnote_and_metadata_element(elem_index, elem, footnotes);
    }

    /// Handle the elements whose `JsonNode` is built from `footnotes` or `elem` alone:
    /// `FootnoteRef`, `FootnoteDefinition`, `CommentDefinition`, and `MetadataBlock`.
    fn handle_footnote_and_metadata_element(
        &mut self,
        elem_index: usize,
        elem: &InternalElement,
        footnotes: &FootnoteCollector,
    ) {
        match elem.kind {
            ElementKind::FootnoteRef => {
                let node = JsonNode::FootnoteRef {
                    number: footnotes.ref_number(elem_index as u32),
                    id: elem.anchor.clone(),
                };
                self.push(node);
            }

            ElementKind::FootnoteDefinition => {
                self.push(footnote_definition_node(elem));
            }

            ElementKind::CommentDefinition => {
                self.push(comment_definition_node(elem));
            }

            ElementKind::MetadataBlock => {
                let entries: Vec<JsonMetadataEntry> = parse_metadata_entries(&elem.text)
                    .into_iter()
                    .map(|(key, value)| JsonMetadataEntry {
                        key: key.to_string(),
                        value: value.to_string(),
                    })
                    .collect();
                let text = if entries.is_empty() && !elem.text.is_empty() {
                    Some(elem.text.clone())
                } else {
                    None
                };
                // Offsets index the block text, so they are listed only beside it.
                let annotations = if text.is_some() {
                    inline_annotations(elem, 0)
                } else {
                    Vec::new()
                };
                let node = JsonNode::MetadataBlock {
                    entries,
                    text,
                    annotations,
                };
                self.push(node);
            }

            _ => {}
        }
    }

    /// Finish the tree: close any still-open containers and sections, append footnote and
    /// comment definitions the per-element pass skipped, and build the final `JsonDocument`.
    fn finish(mut self, doc: &InternalDocument) -> JsonDocument {
        while !self.containers.is_empty() {
            self.close_innermost_container();
        }

        self.close_sections_to_level(0);

        // Footnote definitions live on `ContentLayer::Footnote`, not `ContentLayer::Body`,
        // so the per-element loop above never sees them: `is_body_element` filters them
        // out before the `ElementKind::FootnoteDefinition` arm is reached. That filter is
        // correct — a definition is document furniture, not body flow, and must not be
        // interleaved into whatever section happened to be open when its reference
        // occurred — but it also meant the definition a `[^n]` marker points at was
        // dropped entirely (xberg-io/xberg#288). Collect the ones the main loop skipped
        // and append them once, in document order, at the very end, mirroring how the
        // Markdown renderer (`comrak_bridge::render_markdown`) emits collected footnote
        // definitions after the rest of the tree instead of inline. ~keep
        for elem in &doc.elements {
            if elem.kind == ElementKind::FootnoteDefinition && !is_body_element(elem) {
                self.root_body.push(footnote_definition_node(elem));
            }
        }

        // Comment definitions (#300) live on `ContentLayer::Footnote` too, so they hit
        // the same `is_body_element` filter as footnote definitions above — collect
        // them the same way instead of silently dropping the comment body. ~keep
        for elem in &doc.elements {
            if elem.kind == ElementKind::CommentDefinition && !is_body_element(elem) {
                self.root_body.push(comment_definition_node(elem));
            }
        }

        JsonDocument {
            title: self.title,
            title_annotations: self.title_annotations,
            body: self.root_body,
            annotations: doc.annotations.clone(),
        }
    }
}

/// Build the `JsonDocument` from an `InternalDocument`.
fn build_json_document(doc: &InternalDocument) -> JsonDocument {
    let mut tree = TreeBuilder::new();
    let footnotes = FootnoteCollector::new(doc);

    for (elem_index, elem) in doc.elements.iter().enumerate() {
        if !is_body_element(elem) {
            continue;
        }

        if is_container_end(elem) {
            tree.close_open_container(elem);
            continue;
        }

        tree.handle_body_element(doc, elem_index, elem, &footnotes);
    }

    tree.finish(doc)
}

/// Read a named attribute off an element, if present.
fn get_attribute(elem: &InternalElement, key: &str) -> Option<String> {
    elem.attributes.as_ref().and_then(|attrs| attrs.get(key).cloned())
}

/// The element's annotations whose range fits its text, moved past the `prefix_len` bytes
/// written before that text.
fn inline_annotations(elem: &InternalElement, prefix_len: usize) -> Vec<TextAnnotation> {
    elem.annotations
        .iter()
        .filter(|annotation| {
            elem.text
                .get(annotation.start as usize..annotation.end as usize)
                .is_some()
                && (annotation.kind.math_display().is_none() || valid_math_annotation(&elem.text, annotation))
        })
        .map(|annotation| TextAnnotation {
            start: annotation.start + prefix_len as u32,
            end: annotation.end + prefix_len as u32,
            kind: annotation.kind.clone(),
        })
        .collect()
}

/// Bytes that [`InternalElement::text_with_source_label`] writes before the element's text.
fn source_label_prefix_len(elem: &InternalElement) -> usize {
    match elem.list_item_source_label() {
        Some(label) if !label.is_empty() => label.len() + 1,
        _ => 0,
    }
}

fn footnote_definition_node(elem: &InternalElement) -> JsonNode {
    JsonNode::FootnoteDefinition {
        text: elem.text.clone(),
        id: elem.anchor.clone(),
        annotations: inline_annotations(elem, 0),
    }
}

fn comment_definition_node(elem: &InternalElement) -> JsonNode {
    JsonNode::CommentDefinition {
        text: elem.text.clone(),
        id: elem.anchor.clone(),
        annotations: inline_annotations(elem, 0),
    }
}

/// Close all open sections whose level >= `target_level`.
/// Wraps each closed section as a `JsonNode::Section` and appends to its parent.
fn close_sections_to_level(section_stack: &mut Vec<OpenSection>, root_body: &mut Vec<JsonNode>, target_level: u8) {
    while let Some(top) = section_stack.last() {
        if top.level >= target_level {
            let section = section_stack.pop().expect("checked non-empty");
            let node = JsonNode::Section {
                heading: section.heading,
                level: section.level,
                body: section.body,
                annotations: section.annotations,
            };
            if let Some(parent) = section_stack.last_mut() {
                parent.body.push(node);
            } else {
                root_body.push(node);
            }
        } else {
            break;
        }
    }
}

#[cfg(test)]
mod tests;

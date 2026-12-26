//! JSON tree renderer for `InternalDocument`.
//!
//! Produces a heading-driven tree where headings create nested sections.
//! The output is a JSON object with a `title` (optional) and `body` array
//! of typed nodes. Every non-container [`ElementKind`] maps to a node whose
//! `type` tag is that kind's [`ElementKind::discriminant`] string, so no body
//! content is silently discarded.

use serde::Serialize;

use crate::types::annotations::PdfAnnotation;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

use super::common::{
    FootnoteCollector, NestingKind, RenderState, admonition_body_ends, get_admonition_kind, get_admonition_title,
    get_language, handle_container_end, holds_admonition_blocks, is_body_element, is_container_end,
    parse_metadata_entries,
};
use super::comrak_bridge::{fill_inline_images, marked_sentence, stands_in_sentence};

/// Top-level JSON document.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Serialize)]
pub struct JsonDocument {
    /// Document title, if found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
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
    },
    /// A text paragraph.
    #[serde(rename = "paragraph")]
    Paragraph { text: String },
    /// A table with headers and rows.
    #[serde(rename = "table")]
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// A code block with optional language.
    #[serde(rename = "code")]
    Code {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<String>,
    },
    /// A mathematical formula.
    #[serde(rename = "formula")]
    Formula { text: String },
    /// An ordered or unordered list.
    #[serde(rename = "list")]
    List { ordered: bool, items: Vec<String> },
    /// An image reference.
    #[serde(rename = "image")]
    Image {
        #[serde(skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        src: Option<String>,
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
    },
    /// A citation or bibliographic reference.
    #[serde(rename = "citation")]
    Citation {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// A presentation slide marker with an optional title.
    #[serde(rename = "slide")]
    Slide {
        number: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// A definition-list term.
    #[serde(rename = "definition_term")]
    DefinitionTerm { text: String },
    /// A definition-list description.
    #[serde(rename = "definition_description")]
    DefinitionDescription { text: String },
    /// An admonition / callout (note, warning, tip, …).
    #[serde(rename = "admonition")]
    Admonition {
        kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        text: String,
        /// The blocks of a body that is made of blocks, as a Markdown alert's is.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        body: Vec<JsonNode>,
    },
    /// A raw block preserved verbatim.
    #[serde(rename = "raw_block")]
    RawBlock {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<String>,
    },
    /// A structured metadata block (frontmatter, email headers).
    #[serde(rename = "metadata_block")]
    MetadataBlock {
        entries: Vec<JsonMetadataEntry>,
        /// Raw block text, present only when no `key: value` entries could be parsed.
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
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
    level: u8,
    body: Vec<JsonNode>,
}

/// Tracks an open list being accumulated from ListStart..ListEnd markers.
struct OpenList {
    ordered: bool,
    items: Vec<String>,
}

/// An element's text, with each image of its sentence named where it stands.
fn sentence_text(elem: &InternalElement) -> String {
    match marked_sentence(&elem.text, &elem.annotations, elem.attributes.as_ref()) {
        Some((inline, _)) => fill_inline_images(&inline.text, &inline.images, |image| {
            if image.alt.is_empty() {
                format!("[Image: {}]", image.url)
            } else {
                format!("[Image: {} ({})]", image.alt, image.url)
            }
        }),
        None => elem.text.clone(),
    }
}

/// An admonition whose body is being built, and the tree it interrupted.
struct OpenAdmonition {
    kind: String,
    title: Option<String>,
    text: String,
    section_stack: Vec<OpenSection>,
    root_body: Vec<JsonNode>,
    open_blockquote: Option<Vec<JsonNode>>,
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
/// title, the stack of open headings, the finished root-level nodes, the container-nesting
/// tracker, and the in-progress list/blockquote accumulators.
struct TreeBuilder {
    title: Option<String>,
    section_stack: Vec<OpenSection>,
    root_body: Vec<JsonNode>,
    state: RenderState,
    open_list: Option<OpenList>,
    open_blockquote: Option<Vec<JsonNode>>,
    open_admonitions: Vec<OpenAdmonition>,
}

impl TreeBuilder {
    fn new() -> Self {
        Self {
            title: None,
            section_stack: Vec::new(),
            root_body: Vec::new(),
            state: RenderState::default(),
            open_list: None,
            open_blockquote: None,
            open_admonitions: Vec::new(),
        }
    }

    /// Build the body of an admonition apart, so that its headings, lists and quotes stay in it.
    fn open_admonition(&mut self, elem: &InternalElement) {
        self.open_admonitions.push(OpenAdmonition {
            kind: get_admonition_kind(elem).to_string(),
            title: get_admonition_title(elem).map(|t| t.to_string()),
            text: elem.text.clone(),
            section_stack: std::mem::take(&mut self.section_stack),
            root_body: std::mem::take(&mut self.root_body),
            open_blockquote: self.open_blockquote.take(),
        });
    }

    fn close_admonition(&mut self) {
        self.flush_list();
        self.flush_blockquote();
        self.close_sections_to_level(0);
        let Some(admonition) = self.open_admonitions.pop() else {
            return;
        };
        let body = std::mem::replace(&mut self.root_body, admonition.root_body);
        self.section_stack = admonition.section_stack;
        self.open_blockquote = admonition.open_blockquote;
        self.push(JsonNode::Admonition {
            kind: admonition.kind,
            title: admonition.title,
            text: admonition.text,
            body,
        });
    }

    /// Flush an open blockquote accumulator into the current target.
    fn flush_blockquote(&mut self) {
        if let Some(bq_body) = self.open_blockquote.take() {
            let node = JsonNode::Blockquote { body: bq_body };
            push_to_current(&mut self.root_body, &mut self.section_stack, &mut None, node);
        }
    }

    /// Push a node to the current target (innermost open section, or root body).
    fn push(&mut self, node: JsonNode) {
        push_to_current(
            &mut self.root_body,
            &mut self.section_stack,
            &mut self.open_blockquote,
            node,
        );
    }

    /// Flush an open list accumulator into the current target.
    fn flush_list(&mut self) {
        flush_list(
            &mut self.open_list,
            &mut self.root_body,
            &mut self.section_stack,
            &mut self.open_blockquote,
        );
    }

    /// Close all open sections whose level >= `target_level`.
    fn close_sections_to_level(&mut self, target_level: u8) {
        close_sections_to_level(&mut self.section_stack, &mut self.root_body, target_level);
    }

    /// Handle a `ListEnd`/`QuoteEnd`/other container-closing element.
    fn close_open_container(&mut self, elem: &InternalElement) {
        match elem.kind {
            ElementKind::ListEnd => {
                if let Some(list) = self.open_list.take() {
                    let node = JsonNode::List {
                        ordered: list.ordered,
                        items: list.items,
                    };
                    self.push(node);
                }
            }
            ElementKind::QuoteEnd => self.flush_blockquote(),
            _ => {}
        }
        handle_container_end(&elem.kind, &mut self.state);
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

    /// Handle the elements that directly shape the section/list/blockquote nesting state:
    /// `Title`, `Heading`, `Paragraph`, `ListStart`, `ListItem`, and `QuoteStart`.
    fn handle_structural_element(&mut self, doc: &InternalDocument, elem: &InternalElement) {
        match elem.kind {
            ElementKind::Title if self.title.is_none() && !elem.text.is_empty() => {
                self.title = Some(elem.text.clone());
            }

            ElementKind::Heading { level } => {
                self.flush_list();

                self.close_sections_to_level(level);

                self.section_stack.push(OpenSection {
                    heading: crate::rendering::common::heading_text_with_attributes(&doc.source_format, elem)
                        .into_owned(),
                    level,
                    body: Vec::new(),
                });
            }

            ElementKind::Paragraph => {
                let text = sentence_text(elem);
                if text.is_empty() {
                    return;
                }
                let node = JsonNode::Paragraph { text };
                self.push(node);
            }

            ElementKind::ListStart { ordered } => {
                self.flush_list();
                self.state
                    .push_container(NestingKind::List { ordered, item_count: 0 }, elem.depth);
                self.open_list = Some(OpenList {
                    ordered,
                    items: Vec::new(),
                });
            }

            ElementKind::ListItem { ordered } => {
                // JSON list items are plain strings with no separate marker slot -- a
                // literal source label (e.g. "B.", "(a)") is prefixed onto the item text,
                // same convention the other text-based renderers use.
                let item_text = match elem.list_item_source_label() {
                    Some(label) if !label.is_empty() => format!("{label} {}", sentence_text(elem)),
                    _ => sentence_text(elem),
                };
                if let Some(ref mut list) = self.open_list {
                    list.items.push(item_text);
                } else {
                    let node = JsonNode::List {
                        ordered,
                        items: vec![item_text],
                    };
                    self.push(node);
                }
            }

            ElementKind::QuoteStart => {
                self.flush_list();
                self.state.push_container(NestingKind::BlockQuote, elem.depth);
                self.open_blockquote = Some(Vec::new());
            }

            _ => {}
        }
    }

    /// Handle the elements whose `JsonNode` needs nothing beyond the element itself: `Code`,
    /// `Formula`, `OcrText`, `PageBreak`, and `CommentRef`.
    fn handle_simple_element(&mut self, elem: &InternalElement) {
        match elem.kind {
            ElementKind::Code => {
                self.flush_list();
                let language = get_language(elem).map(|s| s.to_string());
                let node = JsonNode::Code {
                    text: elem.text.clone(),
                    language,
                };
                self.push(node);
            }

            ElementKind::Formula => {
                self.flush_list();
                let node = JsonNode::Formula {
                    text: elem.text.clone(),
                };
                self.push(node);
            }

            ElementKind::OcrText { .. } if !elem.text.is_empty() => {
                let node = JsonNode::Paragraph {
                    text: elem.text.clone(),
                };
                self.push(node);
            }

            ElementKind::PageBreak => {
                self.flush_list();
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
                self.flush_list();
                let node = JsonNode::Citation {
                    text: elem.text.clone(),
                    id: elem.anchor.clone(),
                };
                self.push(node);
            }

            ElementKind::Slide { number } => {
                self.flush_list();
                let node = JsonNode::Slide {
                    number,
                    title: if elem.text.is_empty() {
                        None
                    } else {
                        Some(elem.text.clone())
                    },
                };
                self.push(node);
            }

            ElementKind::DefinitionTerm => {
                self.flush_list();
                let node = JsonNode::DefinitionTerm {
                    text: elem.text.clone(),
                };
                self.push(node);
            }

            ElementKind::DefinitionDescription => {
                self.flush_list();
                let node = JsonNode::DefinitionDescription {
                    text: elem.text.clone(),
                };
                self.push(node);
            }

            ElementKind::Admonition => {
                self.flush_list();
                if holds_admonition_blocks(elem) {
                    self.open_admonition(elem);
                    return;
                }
                let node = JsonNode::Admonition {
                    kind: get_admonition_kind(elem).to_string(),
                    title: get_admonition_title(elem).map(|t| t.to_string()),
                    text: elem.text.clone(),
                    body: Vec::new(),
                };
                self.push(node);
            }

            ElementKind::RawBlock => {
                self.flush_list();
                let node = JsonNode::RawBlock {
                    text: elem.text.clone(),
                    format: get_attribute(elem, "format"),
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
                self.flush_list();
                if let Some(table) = doc.tables.get(table_index as usize) {
                    let (headers, rows) = if table.cells.is_empty() {
                        (Vec::new(), Vec::new())
                    } else {
                        let headers = table.cells[0].clone();
                        let rows = table.cells[1..].to_vec();
                        (headers, rows)
                    };
                    let node = JsonNode::Table {
                        headers,
                        rows,
                        caption: None,
                    };
                    self.push(node);
                }
            }

            ElementKind::Image { image_index } => {
                self.flush_list();
                let image = doc.images.get(image_index as usize);
                let alt = image.and_then(|img| img.description.clone());
                let src = image.and_then(|img| {
                    if !img.data.is_empty() {
                        Some(format!("image_{}.{}", image_index, img.format))
                    } else {
                        img.source_path.clone()
                    }
                });
                let node = JsonNode::Image { alt, src };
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
                self.flush_list();
                let node = JsonNode::FootnoteDefinition {
                    text: elem.text.clone(),
                    id: elem.anchor.clone(),
                };
                self.push(node);
            }

            ElementKind::CommentDefinition => {
                self.flush_list();
                let node = JsonNode::CommentDefinition {
                    text: elem.text.clone(),
                    id: elem.anchor.clone(),
                };
                self.push(node);
            }

            ElementKind::MetadataBlock => {
                self.flush_list();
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
                let node = JsonNode::MetadataBlock { entries, text };
                self.push(node);
            }

            _ => {}
        }
    }

    /// Finish the tree: flush any still-open list/blockquote/sections, append footnote and
    /// comment definitions the per-element pass skipped, and build the final `JsonDocument`.
    fn finish(mut self, doc: &InternalDocument) -> JsonDocument {
        self.flush_list();

        self.flush_blockquote();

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
                self.root_body.push(JsonNode::FootnoteDefinition {
                    text: elem.text.clone(),
                    id: elem.anchor.clone(),
                });
            }
        }

        // Comment definitions (#300) live on `ContentLayer::Footnote` too, so they hit
        // the same `is_body_element` filter as footnote definitions above — collect
        // them the same way instead of silently dropping the comment body. ~keep
        for elem in &doc.elements {
            if elem.kind == ElementKind::CommentDefinition && !is_body_element(elem) {
                self.root_body.push(JsonNode::CommentDefinition {
                    text: elem.text.clone(),
                    id: elem.anchor.clone(),
                });
            }
        }

        JsonDocument {
            title: self.title,
            body: self.root_body,
            annotations: doc.annotations.clone(),
        }
    }
}

/// Build the `JsonDocument` from an `InternalDocument`.
fn build_json_document(doc: &InternalDocument) -> JsonDocument {
    let mut tree = TreeBuilder::new();
    let footnotes = FootnoteCollector::new(doc);
    let admonition_ends = admonition_body_ends(&doc.elements);

    for (elem_index, elem) in doc.elements.iter().enumerate() {
        // The sentence of a later element names an image that stands in one. ~keep
        if !is_body_element(elem) || stands_in_sentence(elem) {
            continue;
        }

        if is_container_end(elem) {
            tree.close_open_container(elem);
        } else {
            tree.handle_body_element(doc, elem_index, elem, &footnotes);
        }

        for _ in 0..admonition_ends[elem_index] {
            tree.close_admonition();
        }
    }

    tree.finish(doc)
}

/// Read a named attribute off an element, if present.
fn get_attribute(elem: &InternalElement, key: &str) -> Option<String> {
    elem.attributes.as_ref().and_then(|attrs| attrs.get(key).cloned())
}

/// Push a node to the current target (innermost open section, or root body).
fn push_to_current(
    root_body: &mut Vec<JsonNode>,
    section_stack: &mut [OpenSection],
    open_blockquote: &mut Option<Vec<JsonNode>>,
    node: JsonNode,
) {
    if let Some(bq) = open_blockquote {
        bq.push(node);
        return;
    }
    if let Some(section) = section_stack.last_mut() {
        section.body.push(node);
    } else {
        root_body.push(node);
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

/// Flush an open list accumulator into the current target.
fn flush_list(
    open_list: &mut Option<OpenList>,
    root_body: &mut Vec<JsonNode>,
    section_stack: &mut [OpenSection],
    open_blockquote: &mut Option<Vec<JsonNode>>,
) {
    if let Some(list) = open_list.take() {
        let node = JsonNode::List {
            ordered: list.ordered,
            items: list.items,
        };
        push_to_current(root_body, section_stack, open_blockquote, node);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::internal_builder::InternalDocumentBuilder;

    #[test]
    fn test_empty_document() {
        let b = InternalDocumentBuilder::new("test");
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert!(parsed.get("title").is_none() || parsed["title"].is_null());
        assert_eq!(parsed["body"], serde_json::json!([]));
    }

    #[test]
    fn test_single_paragraph() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Hello world", vec![], None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["body"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["body"][0]["type"], "paragraph");
        assert_eq!(parsed["body"][0]["text"], "Hello world");
    }

    #[test]
    fn test_heading_creates_section() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(1, "Chapter 1", None, None);
        b.push_paragraph("Chapter content", vec![], None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["body"].as_array().unwrap().len(), 1);
        let section = &parsed["body"][0];
        assert_eq!(section["type"], "section");
        assert_eq!(section["heading"], "Chapter 1");
        assert_eq!(section["level"], 1);
        assert_eq!(section["body"][0]["type"], "paragraph");
        assert_eq!(section["body"][0]["text"], "Chapter content");
    }

    #[test]
    fn test_nested_sections() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(1, "Chapter 1", None, None);
        b.push_paragraph("Intro", vec![], None, None);
        b.push_heading(2, "Section 1.1", None, None);
        b.push_paragraph("Sub content", vec![], None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let section = &parsed["body"][0];
        assert_eq!(section["type"], "section");
        assert_eq!(section["heading"], "Chapter 1");
        assert_eq!(section["level"], 1);
        assert_eq!(section["body"].as_array().unwrap().len(), 2);
        assert_eq!(section["body"][0]["type"], "paragraph");
        let sub_section = &section["body"][1];
        assert_eq!(sub_section["type"], "section");
        assert_eq!(sub_section["heading"], "Section 1.1");
        assert_eq!(sub_section["level"], 2);
        assert_eq!(sub_section["body"][0]["text"], "Sub content");
    }

    #[test]
    fn test_table_in_json() {
        let mut b = InternalDocumentBuilder::new("test");
        let cells = vec![
            vec!["A".to_string(), "B".to_string()],
            vec!["1".to_string(), "2".to_string()],
            vec!["3".to_string(), "4".to_string()],
        ];
        b.push_table_from_cells(&cells, None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let table = &parsed["body"][0];
        assert_eq!(table["type"], "table");
        assert_eq!(table["headers"], serde_json::json!(["A", "B"]));
        assert_eq!(table["rows"], serde_json::json!([["1", "2"], ["3", "4"]]));
    }

    #[test]
    fn test_code_block() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_code("print('hello')", Some("python"), None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let code = &parsed["body"][0];
        assert_eq!(code["type"], "code");
        assert_eq!(code["text"], "print('hello')");
        assert_eq!(code["language"], "python");
    }

    #[test]
    fn test_code_block_no_language() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_code("some code", None, None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let code = &parsed["body"][0];
        assert_eq!(code["type"], "code");
        assert_eq!(code["text"], "some code");
        assert!(code.get("language").is_none() || code["language"].is_null());
    }

    #[test]
    fn test_list() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("Item 1", false, vec![], None, None);
        b.push_list_item("Item 2", false, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let list = &parsed["body"][0];
        assert_eq!(list["type"], "list");
        assert_eq!(list["ordered"], false);
        assert_eq!(list["items"], serde_json::json!(["Item 1", "Item 2"]));
    }

    #[test]
    fn test_ordered_list() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(true);
        b.push_list_item("First", true, vec![], None, None);
        b.push_list_item("Second", true, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let list = &parsed["body"][0];
        assert_eq!(list["type"], "list");
        assert_eq!(list["ordered"], true);
        assert_eq!(list["items"], serde_json::json!(["First", "Second"]));
    }

    #[test]
    fn test_formula() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_formula("E = mc^2", None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let formula = &parsed["body"][0];
        assert_eq!(formula["type"], "formula");
        assert_eq!(formula["text"], "E = mc^2");
    }

    #[test]
    fn test_title_from_title_element() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title("My Document", None, None);
        b.push_paragraph("Content", vec![], None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["title"], "My Document");
        assert_eq!(parsed["body"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["body"][0]["type"], "paragraph");
    }

    #[test]
    fn test_blockquote() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_quote_start();
        b.push_paragraph("Quoted text", vec![], None, None);
        b.push_quote_end();
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let bq = &parsed["body"][0];
        assert_eq!(bq["type"], "blockquote");
        assert_eq!(bq["body"][0]["type"], "paragraph");
        assert_eq!(bq["body"][0]["text"], "Quoted text");
    }

    #[test]
    fn an_alert_body_is_nested_in_its_admonition() {
        let mut b = InternalDocumentBuilder::new("markdown");
        let alert = b.push_admonition("warning", None, None);
        b.push_paragraph("Do not power off.", vec![], None, None);
        b.close_admonition_blocks(alert);
        b.push_paragraph("After.", vec![], None, None);

        assert_eq!(
            render_json(&b.build()),
            concat!(
                r#"{"body":[{"type":"admonition","kind":"warning","text":"","#,
                r#""body":[{"type":"paragraph","text":"Do not power off."}]},"#,
                r#"{"type":"paragraph","text":"After."}]}"#,
            )
        );
    }

    #[test]
    fn test_sibling_sections() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(1, "Chapter 1", None, None);
        b.push_paragraph("Content 1", vec![], None, None);
        b.push_heading(1, "Chapter 2", None, None);
        b.push_paragraph("Content 2", vec![], None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["body"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["body"][0]["heading"], "Chapter 1");
        assert_eq!(parsed["body"][1]["heading"], "Chapter 2");
    }

    #[test]
    fn test_valid_json_output() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title("Test", None, None);
        b.push_heading(1, "H1", None, None);
        b.push_paragraph("Para", vec![], None, None);
        b.push_heading(2, "H2", None, None);
        b.push_code("code", Some("rust"), None, None);
        b.push_formula("x^2", None, None);
        let doc = b.build();
        let json_str = render_json(&doc);
        let result: Result<serde_json::Value, _> = serde_json::from_str(&json_str);
        assert!(result.is_ok(), "JSON output is not valid: {}", json_str);
    }
}

//! Render an `InternalDocument` to plain text.
//!
//! Emits text only, with no formatting. Double newlines separate blocks.
//! Inline text annotations (bold/italic/links) are stripped. Tables are
//! rendered as space-separated columns. Document-level PDF annotations
//! (issue #63), when present, are appended as a trailing "Annotations:"
//! section.

use crate::types::annotations::PdfAnnotation;
use crate::types::document_structure::ContentLayer;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, is_record_group};

use super::common::{
    FootnoteCollector, annotation_display_text, annotation_type_label, get_admonition_kind, get_admonition_title,
    image_ocr_text, is_body_element, parse_metadata_entries, render_table_plain,
};

/// The plain text of a document, with the bytes that each body element writes in it.
pub(crate) struct PlainRendering {
    pub(crate) text: String,
    /// The offset of the annotations in `text`, after their title.
    pub(crate) annotation_separator: Option<usize>,
    pub(crate) spans: ElementSpans,
}

/// Where the body elements of a document are in its plain text.
pub(crate) struct ElementSpans {
    /// The byte range of the text that each element writes, at the element's index in
    /// `doc.elements`. `None` for an element that writes nothing. The trailing whitespace of the
    /// text is cut after the ranges are recorded, so the last ranges can end after the text.
    pub(crate) by_element: Vec<Option<(usize, usize)>>,
    /// The end of the body in the text, after the cut of the trailing whitespace. The note and
    /// comment definitions and the annotations follow it.
    pub(crate) body_end: usize,
}

/// Render an `InternalDocument` to plain text.
pub(crate) fn render_plain(doc: &InternalDocument) -> String {
    render_plain_into(doc, None).0
}

/// Render an `InternalDocument` to plain text, and record the bytes that each element writes.
pub(crate) fn render_plain_with_spans(doc: &InternalDocument) -> PlainRendering {
    let mut by_element = vec![None; doc.elements.len()];
    let (text, annotation_separator, body_end) = render_plain_into(doc, Some(&mut by_element));
    PlainRendering {
        text,
        annotation_separator,
        spans: ElementSpans { by_element, body_end },
    }
}

fn render_plain_into(
    doc: &InternalDocument,
    spans: Option<&mut Vec<Option<(usize, usize)>>>,
) -> (String, Option<usize>, usize) {
    // Sized from the text the elements hold, so one large element (a table's text) is written into
    // the buffer once and not through doublings that leave a quarter of it unused.
    let element_text: usize = doc.elements.iter().map(|element| element.text.len() + 1).sum();
    let mut out = String::with_capacity((doc.elements.len() * 80).max(element_text + element_text / 16));
    let footnotes = FootnoteCollector::new(doc);
    render_body_plain(doc, &footnotes, &mut out, spans);
    let body_end = out.len();
    let annotation_separator = append_tail_plain(doc, &footnotes, &mut out);
    out.truncate(out.trim_end().len());
    // ~keep When the last elements write only whitespace, the cut moves the end of the body back to
    // the end of the text, so the last page with text reaches the note definitions.
    let body_end = body_end.min(out.len());
    (out, annotation_separator, body_end)
}

/// Write the note and comment definitions and the annotations after the body. Returns the
/// offset of the annotations after their title.
fn append_tail_plain(doc: &InternalDocument, footnotes: &FootnoteCollector, out: &mut String) -> Option<usize> {
    append_definitions_plain(doc, ElementKind::FootnoteDefinition, Some(footnotes), out);
    append_definitions_plain(doc, ElementKind::CommentDefinition, None, out);
    let annotations = doc.annotations.as_deref()?;
    let block = render_annotations_plain(annotations);
    if block.is_empty() {
        return None;
    }
    if !out.trim_end().is_empty() {
        out.push_str("\n\n");
    }
    let annotation_separator = out.len() + ANNOTATIONS_TITLE.len();
    out.push_str(&block);
    Some(annotation_separator)
}

/// Write the body elements in document order, with the note markers that `footnotes` numbers.
/// With `spans`, record the output range that each element writes, at the element's index.
fn render_body_plain(
    doc: &InternalDocument,
    footnotes: &FootnoteCollector,
    out: &mut String,
    mut spans: Option<&mut Vec<Option<(usize, usize)>>>,
) {
    let mut last_heading_depth = None;
    let mut after_text_block = false;
    let mut last_writer: Option<usize> = None;
    // ~keep A record group only sets records apart in markdown; plain output keeps the
    // nesting its contents would have outside it, so records add no indentation here.
    let mut open_groups_are_records: Vec<bool> = Vec::new();
    for (i, elem) in doc.elements.iter().enumerate() {
        match elem.kind {
            ElementKind::GroupStart => open_groups_are_records.push(is_record_group(elem.attributes.as_ref())),
            ElementKind::GroupEnd => {
                open_groups_are_records.pop();
            }
            _ => {}
        }
        if !is_body_element(elem) || elem.kind.is_container_start() || elem.kind.is_container_end() {
            continue;
        }
        let start = out.len();
        if elem.kind == ElementKind::FootnoteRef {
            let Some(n) = footnotes.ref_number(i as u32) else {
                continue;
            };
            append_footnote_marker(out, n, after_text_block);
            // ~keep A marker after a text block goes into that block, before its line breaks,
            // so it belongs to the bytes of the element that wrote the block.
            if after_text_block
                && let Some(span) = last_writer
                    .and_then(|last| spans.as_deref_mut().and_then(|spans| spans.get_mut(last)))
                    .and_then(Option::as_mut)
            {
                span.1 += out.len() - start;
                continue;
            }
            after_text_block = true;
        } else {
            let record_depth = u16::try_from(open_groups_are_records.iter().filter(|is_record| **is_record).count())
                .unwrap_or(u16::MAX);
            let depth = elem.depth.saturating_sub(record_depth);
            render_element_plain(doc, elem, depth, out, &mut last_heading_depth);
            let plain_text = elem
                .attributes
                .as_ref()
                .and_then(|attributes| attributes.get(crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE))
                .unwrap_or(&elem.text);
            after_text_block = !plain_text.is_empty()
                && matches!(
                    elem.kind,
                    ElementKind::Title
                        | ElementKind::Heading { .. }
                        | ElementKind::Paragraph
                        | ElementKind::ListItem { .. }
                        | ElementKind::DefinitionDescription
                );
        }
        if out.len() > start {
            last_writer = Some(i);
            if let Some(span) = spans.as_deref_mut().and_then(|spans| spans.get_mut(i)) {
                *span = Some((start, out.len()));
            }
        }
    }
}

/// `depth` is the nesting the element renders at: its own depth outside any record group.
fn render_element_plain(
    doc: &InternalDocument,
    elem: &InternalElement,
    depth: u16,
    out: &mut String,
    heading_depth: &mut Option<u16>,
) {
    let attributes = elem.attributes.as_ref();
    if attributes
        .is_some_and(|attributes| attributes.contains_key(crate::types::internal::MARKDOWN_IMAGE_REFERENCE_ATTRIBUTE))
    {
        if let ElementKind::Image { image_index } = elem.kind
            && let Some(text) = image_ocr_text(doc, elem, image_index)
        {
            append_block_plain(text, out);
        }
        return;
    }
    let projected = attributes
        .and_then(|attributes| attributes.get(crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE))
        .map(|text| {
            let mut projected = elem.clone();
            projected.text.clone_from(text);
            projected
        });
    let elem = projected.as_ref().unwrap_or(elem);
    match elem.kind {
        ElementKind::Title | ElementKind::Heading { .. } | ElementKind::Paragraph => {
            render_text_plain(elem, depth, out, heading_depth)
        }
        ElementKind::ListItem { .. } => render_list_item_plain(elem, out),
        ElementKind::Code | ElementKind::RawBlock => append_verbatim_plain(&elem.text, out),
        ElementKind::Formula | ElementKind::DefinitionDescription => append_block_plain(&elem.text, out),
        ElementKind::Table { table_index } => render_plain_table(doc, elem, table_index, out),
        ElementKind::Image { image_index } => render_image_plain(doc, elem, image_index, out),
        ElementKind::Citation | ElementKind::Slide { .. } | ElementKind::OcrText { .. } => {
            if !elem.text.is_empty() {
                append_block_plain(&elem.text, out);
            }
        }
        ElementKind::DefinitionTerm => {
            out.push_str(&elem.text);
            out.push_str(": ");
        }
        ElementKind::Admonition => render_admonition_plain(elem, out),
        ElementKind::MetadataBlock => render_metadata_plain(&elem.text, out),
        ElementKind::PageBreak => out.push('\n'),
        ElementKind::FootnoteRef
        | ElementKind::FootnoteDefinition
        | ElementKind::CommentRef
        | ElementKind::CommentDefinition
        | ElementKind::ListStart { .. }
        | ElementKind::ListEnd
        | ElementKind::QuoteStart
        | ElementKind::QuoteEnd
        | ElementKind::GroupStart
        | ElementKind::GroupEnd => {}
    }
}

fn render_text_plain(elem: &InternalElement, depth: u16, out: &mut String, last_heading_depth: &mut Option<u16>) {
    if elem.text.is_empty() {
        return;
    }
    let is_heading = matches!(elem.kind, ElementKind::Heading { .. });
    if is_heading {
        if let Some(last_depth) = *last_heading_depth
            && (last_depth == 0 || last_depth == 1)
            && last_depth == depth
            && !out.is_empty()
            && !out.ends_with("\n\n")
        {
            out.push('\n');
        }
        *last_heading_depth = Some(depth);
    }
    if matches!(elem.kind, ElementKind::Paragraph) || (is_heading && depth > 0) {
        out.push_str(&"  ".repeat(depth as usize));
    }
    if is_heading {
        out.push_str(&elem.text_with_source_label());
        out.push_str(&heading_attribute_suffix(elem.attributes.as_ref()));
        out.push('\n');
    } else {
        out.push_str(&elem.text);
        out.push_str("\n\n");
    }
}

/// The ` (key: value, ...)` that plain output writes after a heading's text, and that Markdown
/// writes after an OPML outline's: every public attribute, in key order.
pub(super) fn heading_attribute_suffix(attributes: Option<&ahash::AHashMap<String, String>>) -> String {
    use crate::types::internal::{
        LIST_ITEM_SOURCE_LABEL_ATTRIBUTE, SOURCE_HEADING_LEVEL_ATTRIBUTE, STYLE_NAME_ATTRIBUTE,
        is_internal_only_attribute,
    };

    let mut filtered: Vec<_> = attributes
        .into_iter()
        .flatten()
        .filter(|(key, value)| {
            !key.starts_with("xmlns")
                && !value.is_empty()
                && !is_internal_only_attribute(key)
                && !matches!(
                    key.as_str(),
                    STYLE_NAME_ATTRIBUTE | LIST_ITEM_SOURCE_LABEL_ATTRIBUTE | SOURCE_HEADING_LEVEL_ATTRIBUTE
                )
        })
        .collect();
    filtered.sort_by_key(|(key, _)| key.as_str());
    let formatted: Vec<String> = filtered
        .iter()
        .map(|(key, value)| format!("{}: {}", key, value))
        .collect();
    if formatted.is_empty() {
        String::new()
    } else {
        format!(" ({})", formatted.join(", "))
    }
}

fn render_list_item_plain(elem: &InternalElement, out: &mut String) {
    // Plain text omits generated list markers but retains literal source labels. ~keep
    if let Some(label) = elem.list_item_source_label().filter(|label| !label.is_empty()) {
        out.push_str(label);
        out.push(' ');
    }
    out.push_str(&elem.text);
    out.push('\n');
}

fn append_verbatim_plain(text: &str, out: &mut String) {
    out.push_str(text);
    if !text.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');
}

fn append_block_plain(text: &str, out: &mut String) {
    out.push_str(text);
    out.push_str("\n\n");
}

fn render_plain_table(doc: &InternalDocument, elem: &InternalElement, index: u32, out: &mut String) {
    let Some(table) = doc.tables.get(index as usize) else {
        return;
    };
    let text = if !elem.text.is_empty() {
        elem.text.clone()
    } else if !table.cells.is_empty() {
        render_table_plain(&table.cells)
    } else {
        crate::table_to_markdown(table)
    };
    if !text.trim().is_empty() {
        out.push_str(&text);
        out.push('\n');
    }
}

fn render_image_plain(doc: &InternalDocument, elem: &InternalElement, index: u32, out: &mut String) {
    if let Some(image) = doc.images.get(index as usize) {
        if let Some(description) = image.description.as_deref()
            && !description.is_empty()
        {
            out.push_str("[Image: ");
            out.push_str(description);
            out.push_str("]\n\n");
        }
        if let Some(text) = image_ocr_text(doc, elem, index) {
            append_block_plain(text, out);
        }
    } else if !elem.text.trim().is_empty() {
        // Unresolved archive image references still retain the source caption. ~keep
        out.push_str("[Image: ");
        out.push_str(elem.text.trim());
        out.push_str("]\n\n");
    }
}

fn render_admonition_plain(elem: &InternalElement, out: &mut String) {
    out.push_str(get_admonition_title(elem).unwrap_or_else(|| get_admonition_kind(elem)));
    out.push_str("\n\n");
    if !elem.text.is_empty() {
        append_block_plain(&elem.text, out);
    }
}

fn render_metadata_plain(text: &str, out: &mut String) {
    let entries = parse_metadata_entries(text);
    if !entries.is_empty() {
        for (key, value) in &entries {
            out.push_str(key);
            out.push_str(": ");
            out.push_str(value);
            out.push('\n');
        }
        out.push('\n');
    } else if !text.is_empty() {
        append_verbatim_plain(text, out);
    }
}

/// Write footnote marker `[^n]` at the end of the text block just rendered, or as a
/// paragraph of its own after a block that cannot hold it (a table, a code block).
fn append_footnote_marker(out: &mut String, number: u32, after_text_block: bool) {
    let marker = format!("[^{number}]");
    if after_text_block {
        let end = out.trim_end_matches('\n').len();
        out.insert_str(end, &marker);
    } else {
        out.push_str(&marker);
        out.push_str("\n\n");
    }
}

fn append_definitions_plain(
    doc: &InternalDocument,
    kind: ElementKind,
    footnotes: Option<&FootnoteCollector>,
    out: &mut String,
) {
    let mut definitions = doc
        .elements
        .iter()
        .filter(|elem| elem.kind == kind && elem.layer == ContentLayer::Footnote)
        .peekable();
    if definitions.peek().is_none() {
        return;
    }
    out.push('\n');
    for elem in definitions {
        let number = footnotes
            .zip(elem.anchor.as_deref())
            .and_then(|(footnotes, anchor)| footnotes.anchor_number(anchor));
        if let Some(number) = number {
            out.push_str(&format!("[^{number}]: "));
        }
        append_block_plain(&elem.text, out);
    }
}

const ANNOTATIONS_TITLE: &str = "Annotations";

/// Render the document-level PDF annotations (issue #63) as a plain-text
/// section: an "Annotations:" header followed by one line per annotation.
///
/// Returns an empty string when `annotations` is empty.
fn render_annotations_plain(annotations: &[PdfAnnotation]) -> String {
    if annotations.is_empty() {
        return String::new();
    }

    let mut out = String::from(ANNOTATIONS_TITLE);
    out.push_str(":\n");
    for annotation in annotations {
        out.push_str(annotation_type_label(annotation.annotation_type));
        out.push_str(" (page ");
        out.push_str(&annotation.page_number.to_string());
        out.push(')');

        if let Some(author) = annotation.author.as_deref().filter(|s| !s.is_empty()) {
            out.push_str(" by ");
            out.push_str(author);
        }

        if let Some(text) = annotation_display_text(annotation) {
            out.push_str(": ");
            out.push_str(text);
        }

        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::document_structure::ContentLayer;
    use crate::types::internal_builder::InternalDocumentBuilder;

    #[test]
    fn test_render_plain_title() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_title("My Document", None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(out, "My Document");
    }

    #[test]
    fn test_render_plain_heading() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_heading(2, "Section", None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(out, "  Section");
    }

    #[test]
    fn test_render_plain_paragraph() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Hello world.", vec![], None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(out, "Hello world.");
    }

    #[test]
    fn test_render_plain_list_items() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("Alpha", false, vec![], None, None);
        b.push_list_item("Beta", false, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Alpha\n"), "got: {}", out);
        assert!(out.contains("Beta"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_ordered_list() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(true);
        b.push_list_item("First", true, vec![], None, None);
        b.push_list_item("Second", true, vec![], None, None);
        b.end_list();
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("First"), "got: {}", out);
        assert!(out.contains("Second"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_code_block() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_code("fn main() {}", Some("rust"), None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("fn main() {}"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_formula() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_formula("E = mc^2", None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("E = mc^2"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_table() {
        let mut b = InternalDocumentBuilder::new("test");
        let cells = vec![
            vec!["Name".to_string(), "Age".to_string()],
            vec!["Alice".to_string(), "30".to_string()],
        ];
        b.push_table_from_cells(&cells, None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Name Age"), "got: {}", out);
        assert!(out.contains("Alice 30"), "got: {}", out);
    }

    #[test]
    fn should_use_explicit_plain_text_for_table_when_present() {
        let mut builder = InternalDocumentBuilder::new("test");
        let cells = vec![
            vec!["Name".to_string(), "Age".to_string()],
            vec!["Alice".to_string(), "30".to_string()],
        ];
        let table_index = builder.push_table_from_cells(&cells, None, None);
        builder.set_text(table_index, "Name: Alice\nAge: 30");

        let output = render_plain(&builder.build());

        assert_eq!(output, "Name: Alice\nAge: 30");
    }

    #[test]
    fn test_render_plain_image() {
        let mut b = InternalDocumentBuilder::new("test");
        let image = crate::types::ExtractedImage {
            data: bytes::Bytes::new(),
            format: std::borrow::Cow::Borrowed("png"),
            image_index: 0,
            page_number: None,
            width: None,
            height: None,
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description: Some("A nice photo".to_string()),
            ocr_result: None,
            bounding_box: None,
            source_path: None,
            image_kind: None,
            kind_confidence: None,
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        };
        b.push_image(Some("A nice photo"), image, None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("[Image: A nice photo]"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_image_has_its_ocr_text_once_after_the_description() {
        let mut b = InternalDocumentBuilder::new("test");
        let image = crate::types::ExtractedImage {
            description: Some("A nice photo".to_string()),
            ocr_result: Some(Box::new(crate::types::ExtractedDocument {
                content: "Crate 17 holds forty blue lanterns".to_string(),
                ..Default::default()
            })),
            ..Default::default()
        };
        b.push_image(Some("A nice photo"), image, None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(
            out.trim_end(),
            "[Image: A nice photo]\n\nCrate 17 holds forty blue lanterns"
        );
    }

    #[test]
    fn should_keep_ocr_text_when_an_inline_markdown_image_placeholder_is_hidden() {
        let mut builder = InternalDocumentBuilder::new("markdown");
        let image = crate::types::ExtractedImage {
            description: Some("Logo".to_string()),
            ocr_result: Some(Box::new(crate::types::ExtractedDocument {
                content: "Crate 17 holds forty blue lanterns".to_string(),
                ..Default::default()
            })),
            ..Default::default()
        };
        let image_index = builder.push_image(Some("Logo"), image, None, None);
        builder.merge_attribute(
            image_index,
            crate::types::internal::MARKDOWN_IMAGE_REFERENCE_ATTRIBUTE,
            "true",
        );
        let paragraph = builder.push_paragraph("alpha  omega", vec![], None, None);
        builder.merge_attribute(
            paragraph,
            crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE,
            "alpha Logo omega",
        );
        assert_eq!(
            render_plain(&builder.build()),
            "Crate 17 holds forty blue lanterns\n\nalpha Logo omega"
        );
    }

    #[test]
    fn test_render_plain_image_with_empty_ocr_text_adds_no_empty_block() {
        let mut b = InternalDocumentBuilder::new("test");
        let image = crate::types::ExtractedImage {
            description: Some("A nice photo".to_string()),
            ocr_result: Some(Box::new(crate::types::ExtractedDocument {
                content: String::new(),
                ..Default::default()
            })),
            ..Default::default()
        };
        b.push_image(Some("A nice photo"), image, None, None);
        b.push_paragraph("After", vec![], None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(out, "[Image: A nice photo]\n\nAfter");
    }

    #[test]
    fn test_render_plain_page_break() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Before", vec![], None, None);
        b.push_page_break();
        b.push_paragraph("After", vec![], None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Before"), "got: {}", out);
        assert!(out.contains("After"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_slide() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_slide(1, Some("Slide Title"), None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Slide Title"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_definition_term_and_description() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_definition_term("Rust", None);
        b.push_definition_description("A systems language", None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Rust: "), "got: {}", out);
        assert!(out.contains("A systems language"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_admonition_with_title() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_admonition("warning", Some("Be careful"), None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Be careful"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_admonition_without_title() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_admonition("note", None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("note"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_raw_block() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_raw_block("tex", "\\LaTeX{}", None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("\\LaTeX{}"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_metadata_block() {
        let mut b = InternalDocumentBuilder::new("test");
        let entries = vec![("Author".to_string(), "Alice".to_string())];
        b.push_metadata_block(&entries, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Author: Alice"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_empty_document() {
        let b = InternalDocumentBuilder::new("test");
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(out, "");
    }

    #[test]
    fn test_render_plain_strips_annotations() {
        use crate::types::document_structure::{AnnotationKind, TextAnnotation};
        let mut b = InternalDocumentBuilder::new("test");
        let ann = vec![TextAnnotation {
            start: 0,
            end: 5,
            kind: AnnotationKind::Bold,
        }];
        b.push_paragraph("Hello world", ann, None, None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert_eq!(out, "Hello world");
    }

    #[test]
    fn render_plain_excludes_internal_heading_attributes() {
        use ahash::AHashMap;

        let mut b = InternalDocumentBuilder::new("test");
        let heading = b.push_heading(1, "Service agreement", None, None);
        b.set_attributes(
            heading,
            AHashMap::from_iter([
                ("xberg:internal:font-size-pt".to_string(), "18".to_string()),
                ("role".to_string(), "contract".to_string()),
            ]),
        );

        assert_eq!(render_plain(&b.build()), "Service agreement (role: contract)");
    }

    #[test]
    fn render_plain_leaves_out_the_docx_style_name_of_a_heading() {
        use ahash::AHashMap;

        let mut b = InternalDocumentBuilder::new("test");
        let heading = b.push_heading(1, "Service agreement", None, None);
        b.set_attributes(
            heading,
            AHashMap::from_iter([
                (
                    crate::types::internal::STYLE_NAME_ATTRIBUTE.to_string(),
                    "heading 1".to_string(),
                ),
                ("role".to_string(), "contract".to_string()),
            ]),
        );

        assert_eq!(render_plain(&b.build()), "Service agreement (role: contract)");
    }

    #[test]
    fn test_render_plain_blockquote_content() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_quote_start();
        b.push_paragraph("Quoted text.", vec![], None, None);
        b.push_quote_end();
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Quoted text."), "got: {}", out);
    }

    #[test]
    fn test_render_plain_nested_list() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_list(false);
        b.push_list_item("Outer", false, vec![], None, None);
        b.push_list(false);
        b.push_list_item("Inner", false, vec![], None, None);
        b.end_list();
        b.end_list();
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Outer"), "got: {}", out);
        assert!(out.contains("Inner"), "got: {}", out);
    }

    #[test]
    fn test_render_plain_footnote_definitions_at_end() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Main text", vec![], None, None);
        b.push_footnote_ref("1", "fn1", None);
        let def = b.push_footnote_definition("A note.", "fn1", None);
        b.set_layer(def, ContentLayer::Footnote);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Main text"), "got: {}", out);
        assert!(out.contains("A note."), "got: {}", out);
    }

    /// LaTeX, Markdown, reST, Org, Typst, Djot, DocBook, FictionBook, EPUB and
    /// PPT pushed their definitions without moving them to the footnote layer,
    /// so plain output kept the `[^1]` marker and dropped the note it names.
    #[test]
    fn should_write_a_definition_pushed_without_an_explicit_layer() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Main text", vec![], None, None);
        b.push_footnote_ref("1", "fn1", None);
        b.push_footnote_definition("A note.", "fn1", None);
        let doc = b.build();
        assert_eq!(doc.elements[2].layer, ContentLayer::Footnote);
        assert_eq!(render_plain(&doc), "Main text[^1]\n\n\n[^1]: A note.");
    }

    #[test]
    fn should_write_footnote_markers_and_label_referenced_definitions_in_plain() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_paragraph("Main text", vec![], None, None);
        b.push_footnote_ref("a", "fn-a", None);
        b.push_footnote_ref("b", "fn-b", None);
        b.push_paragraph("Next", vec![], None, None);
        for (text, key) in [("Note a.", "fn-a"), ("Note b.", "fn-b"), ("Unreferenced.", "fn-c")] {
            let def = b.push_footnote_definition(text, key, None);
            b.set_layer(def, ContentLayer::Footnote);
        }
        let out = render_plain(&b.build());
        assert_eq!(
            out,
            "Main text[^1][^2]\n\nNext\n\n\n[^1]: Note a.\n\n[^2]: Note b.\n\nUnreferenced."
        );
    }

    #[test]
    fn test_render_plain_citation() {
        let mut b = InternalDocumentBuilder::new("test");
        b.push_citation("Smith 2024", "smith2024", None);
        let doc = b.build();
        let out = render_plain(&doc);
        assert!(out.contains("Smith 2024"), "got: {}", out);
    }
}

#[cfg(test)]
#[path = "plain_lint_tests.rs"]
mod lint_tests;

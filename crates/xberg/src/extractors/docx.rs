//! DOCX extractor for high-performance text extraction.
//!
//! Supports: Microsoft Word (.docx)

use crate::Result;
use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::ExtractionConfig;
use crate::extraction::office_metadata;
use crate::extraction::package::Package;
use crate::extractors::frontmatter_utils::{set_created_date, set_modified_date};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::security::{SecurityBudget, SecurityLimits};
use crate::types::ExtractedImage;
use crate::types::internal::{InternalDocument, SOURCE_HEADING_LEVEL_ATTRIBUTE, STYLE_NAME_ATTRIBUTE};
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata_keys;
use crate::types::{
    DocxMetadata, FormatMetadata, GridCell, Metadata, PageBoundary, PageContent, PageInfo, PageStructure, PageUnitType,
    Table, TableGrid,
};
use ahash::AHashMap;
use async_trait::async_trait;
use bytes::Bytes;
use std::borrow::Cow;
use std::io::Cursor;
use std::sync::Arc;
#[cfg_attr(alef, alef(skip))]
/// High-performance DOCX extractor.
///
/// This extractor provides:
/// - Fast text extraction via streaming XML parsing
/// - Comprehensive metadata extraction (core.xml, app.xml, custom.xml)
pub struct DocxExtractor;

impl DocxExtractor {
    /// Create a new DOCX extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

/// Open `path` as shared bytes without copying a memory-mapped file to the heap.
#[cfg(async_native)]
async fn open_shared(path: &std::path::Path, cancel: Option<&CancellationToken>) -> Result<Bytes> {
    let path = path.to_path_buf();
    let open = move || crate::core::io::open_file_bytes(&path).map(Bytes::from_owner);
    match crate::core::runtime::current_global_runtime() {
        Some(runtime) => crate::core::runtime::run_blocking(&runtime, cancel, move |_| open()).await,
        None => open(),
    }
}

impl Default for DocxExtractor {
    fn default() -> Self {
        Self::new()
    }
}

/// Attribute key set to `"true"` on every element that belongs to a table of contents
/// (a `w:sdt` with a `Table of Contents` doc-part gallery, or a `TOC` field code).
const TOC_ENTRY_ATTRIBUTE: &str = "toc_entry";

/// Resolve a drawing's alt text: `wp:docPr/@descr`, falling back to `@name` (#81).
///
/// Word writes `@descr` only when the author fills in the description field, but always
/// writes `@name`. Without the fallback an image the author named but never described
/// reaches output carrying no alt text at all.
///
/// Shared by the placeholder element path and the `ExtractedImage` path so the two
/// cannot disagree about what a given image is called.
fn drawing_alt_text(drawing: &crate::extraction::docx::drawing::Drawing) -> Option<String> {
    let properties = drawing.doc_properties.as_ref()?;
    properties
        .description
        .clone()
        .filter(|description| !description.is_empty())
        .or_else(|| properties.name.clone().filter(|name| !name.is_empty()))
}

/// Whether the drawing carries a description written by the author or by Word, not only a shape name.
fn drawing_has_description(drawing: &crate::extraction::docx::drawing::Drawing) -> bool {
    drawing
        .doc_properties
        .as_ref()
        .and_then(|properties| properties.description.as_deref())
        .is_some_and(|description| !description.is_empty())
}

/// Anchor key shared by a note's reference and its definition.
///
/// Word numbers footnotes and endnotes independently, so footnote 1 and endnote 1
/// need different keys. The "fn"/"en" prefixes match the ODT and WordPerfect
/// extractors (#118).
fn note_key(note_type: crate::extraction::docx::parser::NoteType, id: &str) -> String {
    match note_type {
        crate::extraction::docx::parser::NoteType::Footnote => format!("fn{id}"),
        crate::extraction::docx::parser::NoteType::Endnote => format!("en{id}"),
    }
}

/// Build an `InternalDocument` from parsed DOCX data.
///
/// Creates a flat element list with headings, paragraphs, lists, tables, images,
/// footnotes/endnotes (with relationships), and hyperlinks (as InternalLink relationships).
///
/// When `inject_placeholders` is `false`, `Drawing` elements are **not** pushed into the
/// returned `InternalDocument`, so they will not appear in `ExtractedDocument::elements`.
/// Image data is still extracted separately by the caller.
fn build_internal_document(
    doc: &crate::extraction::docx::parser::Document,
    hyperlinks: &crate::extraction::docx::parser::BodyHyperlinks,
    inject_placeholders: bool,
    tables: &[Table],
    annotations: &mut [Vec<crate::types::TableCellAnnotation>],
) -> InternalDocument {
    use crate::types::document_structure::ContentLayer;
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalElement, RelationshipKind, RelationshipTarget};
    use crate::types::uri::ExtractedUri;

    let mut builder = InternalDocumentBuilder::new("docx");

    let mut current_list_numbering_id: Option<i64> = None;
    let mut current_list_nesting_level: i64 = 0;
    let mut open_list_count: i64 = 0;
    let mut current_page = 1;

    // Bookmark name -> the element it starts in, and the internal (`#anchor`) links
    // waiting on it. A table of contents precedes the headings it points at, so the
    // targets are only known once the whole body has been walked. Resolving here rather
    // than through `InternalElement::anchor` leaves the heading slug anchors that
    // `push_heading` generates intact.
    let mut bookmark_elements: AHashMap<String, u32> = AHashMap::new();
    let mut pending_anchor_links: Vec<(u32, String, RelationshipKind)> = Vec::new();
    // The label Word paints on each list item, attached once the lists are built. ~keep
    let mut word_list_labels: AHashMap<u32, &str> = AHashMap::new();

    for element in &doc.elements {
        match element {
            crate::extraction::docx::parser::DocumentElement::Paragraph(idx) => {
                let paragraph = &doc.paragraphs[*idx];

                let (text, annotations, math_formulas) = collect_run_annotations(&paragraph.runs);
                for run in &paragraph.runs {
                    if let Some((latex, false)) = &run.math_latex {
                        builder.record_formula(latex, Some(current_page));
                    }
                }

                if text.is_empty() && math_formulas.is_empty() {
                    if current_list_numbering_id.is_some() {
                        for _ in 0..open_list_count {
                            builder.end_list();
                        }
                        current_list_numbering_id = None;
                        open_list_count = 0;
                    }
                    // A paragraph holding only note references has no text, but its references
                    // are still the document's: they follow the block before it. ~keep
                    push_note_refs(&mut builder, doc.note_refs_by_paragraph.get(idx), current_page);
                    continue;
                }

                let heading_level = paragraph.style.as_deref().and_then(|s| doc.resolve_heading_level(s));

                let is_quote_style = paragraph.style.as_deref().is_some_and(|s| {
                    let lower = s.to_ascii_lowercase();
                    lower == "quote"
                        || lower == "blockquote"
                        || lower == "intenseq"
                        || lower == "intensequote"
                        || lower.contains("quote")
                });

                // A heading's display equations follow its note and comment refs, which attach to the block they
                // follow, so the refs stay on the heading and the equations in the heading's section. ~keep
                let formulas_after_refs: &[String] = if heading_level.is_some() && !text.trim().is_empty() {
                    &math_formulas
                } else {
                    &[]
                };

                let element_idx: Option<u32> = if let Some(level) = heading_level {
                    if current_list_numbering_id.is_some() {
                        for _ in 0..open_list_count {
                            builder.end_list();
                        }
                        current_list_numbering_id = None;
                        open_list_count = 0;
                    }
                    let heading_idx = (!text.trim().is_empty()).then(|| {
                        let heading = builder.push_heading(level, &text, Some(current_page), None);
                        if !annotations.is_empty() {
                            builder.set_annotations(heading, annotations.clone());
                        }
                        if let Some(label) = doc.list_labels.get(idx) {
                            builder.set_list_item_source_label(heading, label.as_str());
                        }
                        // `level` stops at 6; Word goes to 9. A `Title` style keeps level 1 whatever
                        // outline level it inherits, so it was not capped.
                        if level == 6
                            && let Some(source_level) = paragraph
                                .style
                                .as_deref()
                                .and_then(|s| doc.resolve_outline_level(s))
                                .filter(|outline| (6..=8).contains(outline))
                        {
                            builder.merge_attribute(
                                heading,
                                SOURCE_HEADING_LEVEL_ATTRIBUTE,
                                (source_level + 1).to_string(),
                            );
                        }
                        heading
                    });
                    heading_idx.or_else(|| push_formulas(&mut builder, &math_formulas, current_page))
                } else if is_quote_style {
                    if current_list_numbering_id.is_some() {
                        for _ in 0..open_list_count {
                            builder.end_list();
                        }
                        current_list_numbering_id = None;
                        open_list_count = 0;
                    }
                    builder.push_quote_start();
                    // Before the quote text, where a plain paragraph puts its equations too. ~keep
                    let formula_idx = push_formulas(&mut builder, &math_formulas, current_page);
                    let para_idx = (!text.trim().is_empty())
                        .then(|| builder.push_paragraph(&text, annotations.clone(), Some(current_page), None));
                    builder.push_quote_end();
                    para_idx.or(formula_idx)
                } else if let Some(nid) = paragraph.numbering_id {
                    let formula_idx = push_formulas(&mut builder, &math_formulas, current_page);
                    if !text.trim().is_empty() {
                        let nlvl = paragraph.numbering_level.unwrap_or(0);
                        let is_ordered = paragraph
                            .numbering_id
                            .zip(paragraph.numbering_level)
                            .and_then(|(nid, nlvl)| doc.numbering_defs.get(&(nid, nlvl)))
                            .is_some_and(|lt| *lt == crate::extraction::docx::parser::ListType::Numbered);
                        if current_list_numbering_id != Some(nid) {
                            if current_list_numbering_id.is_some() {
                                for _ in 0..open_list_count {
                                    builder.end_list();
                                }
                            }
                            builder.push_list(is_ordered);
                            current_list_numbering_id = Some(nid);
                            current_list_nesting_level = nlvl;
                            open_list_count = 1;
                        } else if nlvl > current_list_nesting_level {
                            let depth_increase = nlvl - current_list_nesting_level;
                            for _ in 0..depth_increase {
                                builder.push_list(is_ordered);
                                open_list_count += 1;
                            }
                            current_list_nesting_level = nlvl;
                        } else if nlvl < current_list_nesting_level {
                            let depth_decrease = current_list_nesting_level - nlvl;
                            for _ in 0..depth_decrease {
                                builder.end_list();
                                open_list_count = open_list_count.saturating_sub(1);
                            }
                            current_list_nesting_level = nlvl;
                        }
                        let li_idx =
                            builder.push_list_item(&text, is_ordered, annotations.clone(), Some(current_page), None);
                        if let Some(label) = doc.list_labels.get(idx) {
                            word_list_labels.insert(li_idx, label.as_str());
                        }
                        Some(li_idx)
                    } else {
                        formula_idx
                    }
                } else {
                    if current_list_numbering_id.is_some() {
                        for _ in 0..open_list_count {
                            builder.end_list();
                        }
                        current_list_numbering_id = None;
                        open_list_count = 0;
                    }
                    let formula_idx = push_formulas(&mut builder, &math_formulas, current_page);
                    if !text.trim().is_empty() {
                        let para_idx = builder.push_paragraph(&text, annotations.clone(), Some(current_page), None);
                        Some(para_idx)
                    } else {
                        formula_idx
                    }
                };

                if let Some(elem_idx) = element_idx {
                    if let Some(style_name) = paragraph.style.as_deref().and_then(|s| doc.resolve_style_name(s)) {
                        builder.merge_attribute(elem_idx, STYLE_NAME_ATTRIBUTE, style_name);
                    }

                    // Table-of-contents membership (#1452). Marked on the element rather
                    // than expressed as a content layer so it stays additive.
                    if paragraph.in_table_of_contents {
                        builder.merge_attribute(elem_idx, TOC_ENTRY_ATTRIBUTE, "true");
                    }

                    for bookmark in &paragraph.bookmarks {
                        bookmark_elements.entry(bookmark.clone()).or_insert(elem_idx);
                    }

                    let mut links = hyperlinks.get(idx).into_iter().flatten().peekable();
                    for (run_index, run) in paragraph.runs.iter().enumerate() {
                        if run.math_latex.is_some() || run.text.is_empty() {
                            continue;
                        }
                        if let Some(ref url) = run.hyperlink_url {
                            if let Some(anchor_key) = url.strip_prefix('#') {
                                // A link inside a TOC is what makes that TOC navigable, so
                                // it is reported as `TocEntry` rather than a generic
                                // internal link.
                                let kind = if paragraph.in_table_of_contents {
                                    RelationshipKind::TocEntry
                                } else {
                                    RelationshipKind::InternalLink
                                };
                                pending_anchor_links.push((elem_idx, anchor_key.to_string(), kind));
                            }
                            let label = links.next_if(|range| range.start == run_index).map_or_else(
                                || run.text.clone(),
                                |range| {
                                    paragraph.runs[range.clone()]
                                        .iter()
                                        .map(|run| run.text.as_str())
                                        .collect()
                                },
                            );
                            // Preserve URI admission counts and the later first-target dedup. ~keep
                            builder.push_uri(ExtractedUri::hyperlink(url.as_str(), Some(label)));
                        }
                    }

                    push_note_refs(&mut builder, doc.note_refs_by_paragraph.get(idx), current_page);

                    // Comment reference markers (#82, #300). Structurally a comment is
                    // the same shape as a footnote (a marker in the body, a definition
                    // elsewhere), sourced from `word/comments.xml` instead of
                    // `word/footnotes.xml`, but it is routed through the dedicated
                    // `CommentRef`/`NodeContent::Comment` machinery so a consumer can
                    // tell a reviewer comment apart from an authored footnote. ~keep
                    let mut search_start = 0;
                    while let Some(start) = text[search_start..].find("[cmt:") {
                        let abs_start = search_start + start;
                        if let Some(end) = text[abs_start..].find(']') {
                            let comment_id = &text[abs_start + 5..abs_start + end];
                            if !comment_id.is_empty() {
                                let key = format!("cmt{}", comment_id);
                                builder.push_comment_ref(comment_id, &key, Some(current_page));
                            }
                            search_start = abs_start + end + 1;
                        } else {
                            break;
                        }
                    }
                } else {
                    push_note_refs(&mut builder, doc.note_refs_by_paragraph.get(idx), current_page);
                }
                push_formulas(&mut builder, formulas_after_refs, current_page);
            }
            crate::extraction::docx::parser::DocumentElement::Table(idx) => {
                if current_list_numbering_id.is_some() {
                    for _ in 0..open_list_count {
                        builder.end_list();
                    }
                    current_list_numbering_id = None;
                    open_list_count = 0;
                }
                let table = &doc.tables[*idx];
                if let Some(ref props) = table.properties
                    && let Some(ref caption) = props.caption
                    && !caption.is_empty()
                {
                    builder.push_paragraph(caption, vec![], Some(current_page), None);
                }
                // A gridSpan/vMerge cell is written once at its origin and left blank in the
                // columns/rows it covers, matching `Table::to_cell_grid` — the grid a
                // consumer sees must not diverge from the one `Table::to_markdown` already
                // renders correctly (xberg-io/xberg#1549). ~keep
                let table_note_refs = doc.note_refs_by_table.get(idx);
                // With no note markers to remove, `tables[idx]` was written from this same table by the
                // same grid writer: its cells, Markdown, header and styles are the grid, and `annotations`
                // its equations and scripts, so nothing is rendered a second time. ~keep
                let converted = &tables[*idx];
                let without_note_markers = table_note_refs.map(|_| table_without_note_markers(table));
                let grid_table = without_note_markers.as_ref().unwrap_or(table);
                let rerendered = without_note_markers.as_ref().map(|marker_free| {
                    let (cells, annotations) = crate::rendering::table_math::split_cell_grid(
                        marker_free.to_markdown_cell_grid_with_annotations(),
                    );
                    let columns = table.declares_header_row().then(|| cells.first().cloned()).flatten();
                    (cells, annotations, columns)
                });
                let (cells, annotations, columns) = match rerendered {
                    Some((cells, annotations, columns)) => (cells, annotations, columns),
                    None => (
                        converted.cells.clone(),
                        std::mem::take(&mut annotations[*idx]),
                        converted.columns.clone(),
                    ),
                };
                if !cells.is_empty() {
                    let element_index = push_docx_table(
                        &mut builder,
                        grid_table,
                        &cells,
                        annotations,
                        &converted.cell_styles,
                        columns,
                        Some(current_page),
                    );
                    // The cells hold Markdown (links, emphasis); Plain output holds the same grid as text. ~keep
                    builder.merge_attribute(
                        element_index,
                        crate::types::internal::MARKDOWN_PLAIN_TEXT_ATTRIBUTE,
                        crate::rendering::common::render_table_plain(
                            &grid_table
                                .to_cell_grid(crate::extraction::docx::parser::Paragraph::to_text_with_math_delimiters),
                        ),
                    );
                }
                push_note_refs(&mut builder, table_note_refs, current_page);
            }
            crate::extraction::docx::parser::DocumentElement::Drawing(idx) => {
                let drawing = &doc.drawings[*idx];

                // A drawn shape has no picture data, so no image element carries its description;
                // the description is text the author wrote, so it is a paragraph in its place. A
                // description of punctuation only (`""`) holds no text and is left out.
                let shape_description = drawing
                    .image_ref
                    .is_none()
                    .then(|| drawing.doc_properties.as_ref()?.description.as_deref())
                    .flatten()
                    .filter(|description| description.chars().any(char::is_alphanumeric));
                let textbox_text = drawing
                    .text_box_content
                    .as_deref()
                    .filter(|text| !text.trim().is_empty());
                for text in shape_description.into_iter().chain(textbox_text) {
                    if current_list_numbering_id.is_some() {
                        for _ in 0..open_list_count {
                            builder.end_list();
                        }
                        current_list_numbering_id = None;
                        open_list_count = 0;
                    }
                    builder.push_paragraph(text, vec![], Some(current_page), None);
                }

                if drawing.image_ref.is_none() {
                    continue;
                }

                if !inject_placeholders {
                    continue;
                }

                if current_list_numbering_id.is_some() {
                    for _ in 0..open_list_count {
                        builder.end_list();
                    }
                    current_list_numbering_id = None;
                    open_list_count = 0;
                }
                let description = drawing_alt_text(drawing);

                let bbox = match &drawing.drawing_type {
                    crate::extraction::docx::drawing::DrawingType::Anchored(anchor) => {
                        let x = anchor.position_h.as_ref().and_then(|p| p.offset).unwrap_or(0);
                        let y = anchor.position_v.as_ref().and_then(|p| p.offset).unwrap_or(0);
                        let (cx, cy) = drawing.extent.as_ref().map(|e| (e.cx, e.cy)).unwrap_or((0, 0));
                        if x != 0 || y != 0 || cx != 0 || cy != 0 {
                            const EMU_PER_PT: f64 = 914_400.0 / 72.0;
                            Some(BoundingBox {
                                x0: x as f64 / EMU_PER_PT,
                                y0: y as f64 / EMU_PER_PT,
                                x1: (x + cx) as f64 / EMU_PER_PT,
                                y1: (y + cy) as f64 / EMU_PER_PT,
                            })
                        } else {
                            None
                        }
                    }
                    _ => None,
                };

                let kind = ElementKind::Image {
                    image_index: *idx as u32,
                };
                let text_val = description.as_deref().unwrap_or("");
                let elem = InternalElement::text(kind, text_val, 0).with_page(current_page);
                let elem = if let Some(b) = bbox { elem.with_bbox(b) } else { elem };
                let img_elem_idx = builder.push_element(elem);

                let mut attrs = AHashMap::new();
                if let Some(ref rid) = drawing.image_ref
                    && let Some(path) = doc.image_relationships.get(rid)
                {
                    attrs.insert("image_uri".to_string(), path.clone());
                }
                // Wire the drawing's physical size (#81) into output attributes so
                // consumers can lay out the image without re-deriving it from EMUs.
                if let Some(ref extent) = drawing.extent {
                    attrs.insert("width_inches".to_string(), format!("{:.2}", extent.width_inches()));
                    attrs.insert("height_inches".to_string(), format!("{:.2}", extent.height_inches()));
                }
                if !attrs.is_empty() {
                    builder.set_attributes(img_elem_idx, attrs);
                }
                // A drawing with no description carries only its shape name (`Picture 1`), which is
                // not document text, so Plain output shows only the text OCR reads from it. ~keep
                if !drawing_has_description(drawing) {
                    builder.merge_attribute(
                        img_elem_idx,
                        crate::types::internal::MARKDOWN_IMAGE_REFERENCE_ATTRIBUTE,
                        "true",
                    );
                }
            }
            crate::extraction::docx::parser::DocumentElement::PageBreak => {
                builder.push_page_break_with_page(Some(current_page));
                current_page += 1;
            }
        }
    }

    if current_list_numbering_id.is_some() {
        for _ in 0..open_list_count {
            builder.end_list();
        }
    }

    // Word stores first-page, even-page and odd-page variants as separate parts, and a variant
    // is often a verbatim copy of another; only the parts a section activates are emitted, each
    // distinct text once, after the body.
    let (active_headers, active_footers) = doc.active_headers_footers();
    let mut seen_headers = ahash::AHashSet::new();
    for hf in active_headers {
        push_header_footer_content(&mut builder, hf, ContentLayer::Header, &mut seen_headers);
    }
    let mut seen_footers = ahash::AHashSet::new();
    for hf in active_footers {
        push_header_footer_content(&mut builder, hf, ContentLayer::Footer, &mut seen_footers);
    }

    for note in doc.footnotes.iter().chain(doc.endnotes.iter()) {
        let (text, annotations) = paragraphs_markdown(&note.paragraphs, " ");
        if !text.is_empty() {
            let key = note_key(note.note_type, &note.id);
            let idx = builder.push_footnote_definition_with_annotations(&text, annotations, &key, None);
            builder.set_layer(idx, ContentLayer::Footnote);
        }
    }

    // Comment definitions (#82, #300) — see the comment-reference scan above.
    for comment in &doc.comments {
        let (text, annotations) = paragraphs_markdown(&comment.paragraphs, " ");
        if !text.is_empty() {
            let key = format!("cmt{}", comment.id);
            let idx = builder.push_comment_definition_with_annotations(&text, annotations, &key, None);
            builder.set_layer(idx, ContentLayer::Footnote);
        }
    }

    // Resolve internal (`w:anchor`) links against the bookmarks collected above. A TOC
    // entry's several runs share one `w:hyperlink`, so the same (source, bookmark) pair
    // arrives once per run and is emitted only once. An unknown bookmark stays a
    // `Key` target, which `derive::resolve_relationships` reports as one warning.
    let mut linked: std::collections::HashSet<(u32, &str)> = std::collections::HashSet::new();
    for (source, anchor_key, kind) in &pending_anchor_links {
        if !linked.insert((*source, anchor_key.as_str())) {
            continue;
        }
        let target = match bookmark_elements.get(anchor_key) {
            Some(&target_idx) => RelationshipTarget::Index(target_idx),
            None => RelationshipTarget::Key(anchor_key.clone()),
        };
        builder.push_relationship(*source, target, *kind);
    }

    let mut document = builder.build();
    attach_word_list_labels(&mut document, &word_list_labels);
    document
}

/// Attach the label Word paints to each list item whose number the renderers would not write.
///
/// The number Word paints is not in a paragraph's text. Without a label the renderers number
/// an ordered list's items from 1, and they write a labelled item as a bullet led by its label.
/// So a plain `N.` on the Nth item of its list is left off, as it would only turn `1. Item`
/// into `- 1\. Item`; every other label is kept: `Q4.`, `(b)`, `3.1`, or a list Word starts
/// at 3 or carries on across a heading.
fn attach_word_list_labels(document: &mut InternalDocument, labels: &AHashMap<u32, &str>) {
    use crate::types::internal::ElementKind;

    let mut positions: Vec<u32> = Vec::new();
    for (index, element) in document.elements.iter_mut().enumerate() {
        match element.kind {
            ElementKind::ListStart { .. } => positions.push(0),
            ElementKind::ListEnd => {
                positions.pop();
            }
            ElementKind::ListItem { ordered } => {
                let position = positions.last_mut().map(|position| {
                    *position += 1;
                    *position
                });
                let Some(label) = u32::try_from(index).ok().and_then(|index| labels.get(&index)) else {
                    continue;
                };
                let rendered_anyway = ordered && position.is_some_and(|position| *label == format!("{position}."));
                if !rendered_anyway {
                    element.set_list_item_source_label(*label);
                }
            }
            _ => {}
        }
    }
}

/// Push `table`'s converted grid. A cell's paragraphs are separate lines, and a merged table keeps
/// its spans in a retained grid, which the document structure and HTML output read.
#[allow(clippy::too_many_arguments)] // ~keep: the arguments of `push_annotated_table` and the source table
fn push_docx_table(
    builder: &mut InternalDocumentBuilder,
    table: &crate::extraction::docx::parser::Table,
    cells: &[Vec<String>],
    annotations: Vec<crate::types::TableCellAnnotation>,
    cell_styles: &[crate::types::TableCellStyle],
    columns: Option<Vec<String>>,
    page: Option<u32>,
) -> u32 {
    let spans = table.merged_cell_spans();
    // A retained grid is used only when every row has its width, and a source row can be shorter.
    let padded;
    let cells = if spans.is_some() {
        let width = cells.iter().map(Vec::len).max().unwrap_or(0);
        padded = cells
            .iter()
            .map(|row| {
                let mut row = row.clone();
                row.resize(width, String::new());
                row
            })
            .collect::<Vec<_>>();
        padded.as_slice()
    } else {
        cells
    };
    let grid = spans.map(|spans| merged_table_grid(&spans, cells, cell_styles, columns.as_deref()));
    let element_index = builder.push_annotated_table(cells, annotations, cell_styles, columns, page);
    if cells.iter().flatten().any(|cell| cell.contains('\n')) {
        builder.merge_attribute(
            element_index,
            crate::types::internal::HARD_LINE_BREAKS_ATTRIBUTE,
            String::new(),
        );
    }
    if let Some(grid) = grid {
        let encoded = serde_json::to_string(&grid).expect("a table grid is always serialisable");
        builder.merge_attribute(
            element_index,
            crate::types::internal::NATIVE_TABLE_GRID_ATTRIBUTE,
            encoded,
        );
    }
    element_index
}

fn merged_table_grid(
    spans: &[crate::extraction::docx::parser::CellSpan],
    cells: &[Vec<String>],
    cell_styles: &[crate::types::TableCellStyle],
    columns: Option<&[String]>,
) -> TableGrid {
    // `columns` is the header row's text, so this is `Table::has_header_row`. ~keep
    let has_header_row = columns.is_some_and(|columns| columns.iter().any(|column| !column.trim().is_empty()));
    let mut styles: AHashMap<(u32, u32), &crate::types::TableCellStyle> = AHashMap::with_capacity(cell_styles.len());
    for style in cell_styles {
        styles.entry((style.row, style.col)).or_insert(style);
    }
    let grid_cells = spans
        .iter()
        .map(|span| {
            let style = styles.get(&(span.row, span.col)).copied();
            GridCell {
                content: cells[span.row as usize][span.col as usize].clone(),
                row: span.row,
                col: span.col,
                row_span: span.row_span,
                col_span: span.col_span,
                is_header: span.row == 0 && has_header_row,
                bbox: None,
                heading_level: style.and_then(|style| style.heading_level),
                style_name: style.and_then(|style| style.style_name.clone()),
            }
        })
        .collect();
    TableGrid {
        rows: cells.len() as u32,
        cols: cells.first().map_or(0, Vec::len) as u32,
        cells: grid_cells,
    }
}

/// Push a header's or footer's paragraphs and tables (#85 — headers/footers now
/// parse tables via the shared body element loop, where they previously couldn't).
fn push_header_footer_content(
    builder: &mut InternalDocumentBuilder,
    hf: &crate::extraction::docx::parser::HeaderFooter,
    layer: crate::types::document_structure::ContentLayer,
    seen: &mut ahash::AHashSet<String>,
) {
    let (text, annotations) = paragraphs_markdown(&hf.paragraphs, "\n");
    // ~keep Keys carry a kind prefix so a paragraph whose text happens to spell a table's cell
    // grid cannot suppress that table.
    if !text.is_empty() && seen.insert(format!("p:{text}:{annotations:?}")) {
        let idx = builder.push_paragraph(&text, annotations, None, None);
        builder.set_layer(idx, layer);
    }

    for table in &hf.tables {
        // Previously read no span at all, so a merged header/footer cell shifted every
        // following cell left; now shares the same origin-once grid as body tables
        // (xberg-io/xberg#1549). ~keep
        let (cells, annotations) =
            crate::rendering::table_math::split_cell_grid(table.to_markdown_cell_grid_with_annotations());
        if !cells.is_empty() && seen.insert(format!("t:{cells:?}:{annotations:?}")) {
            let columns = table.declares_header_row().then(|| cells[0].clone());
            let idx = push_docx_table(builder, table, &cells, annotations, &[], columns, None);
            builder.set_layer(idx, layer);
        }
    }
}

/// Join paragraphs' Markdown with `separator`, their scripts as annotations on the joined text.
fn paragraphs_markdown(
    paragraphs: &[crate::extraction::docx::parser::Paragraph],
    separator: &str,
) -> (String, Vec<crate::types::TextAnnotation>) {
    let mut text = String::new();
    let mut annotations = Vec::new();
    for (index, paragraph) in paragraphs.iter().enumerate() {
        if index > 0 {
            text.push_str(separator);
        }
        let offset = text.len() as u32;
        let (paragraph_text, _, scripts) = paragraph.runs_to_markdown_with_annotations();
        text.push_str(&paragraph_text);
        annotations.extend(scripts.into_iter().map(|mut annotation| {
            annotation.start += offset;
            annotation.end += offset;
            annotation
        }));
    }
    (text, annotations)
}

/// Push a paragraph's display equations as formula elements, returning the first one's index. A paragraph
/// that holds nothing else is that element, so its bookmarks and links resolve to the equation.
fn push_formulas(builder: &mut InternalDocumentBuilder, formulas: &[String], page: u32) -> Option<u32> {
    let mut first = None;
    for formula in formulas {
        let idx = builder.push_formula(formula, Some(page), None);
        first.get_or_insert(idx);
    }
    first
}

/// Collect plain text, annotations, and math formulas from a slice of Runs.
///
/// Returns `(plain_text, annotations, math_formulas)` where:
/// - `plain_text` keeps inline equations in their original position, including `$` delimiters
/// - `annotations` are byte-offset-based formatting annotations for the plain text
/// - `math_formulas` are display equations emitted as separate Formula nodes
fn collect_run_annotations(
    runs: &[crate::extraction::docx::parser::Run],
) -> (String, Vec<crate::types::TextAnnotation>, Vec<String>) {
    use crate::types::builder;

    let mut text = String::new();
    let mut annotations = Vec::new();
    let mut math_formulas = Vec::new();

    for run in runs {
        if let Some((ref latex, is_display)) = run.math_latex {
            if !latex.is_empty() {
                if is_display {
                    math_formulas.push(latex.clone());
                } else {
                    let start = text.len() as u32;
                    text.push('$');
                    text.push_str(latex);
                    text.push('$');
                    annotations.push(crate::types::TextAnnotation {
                        start,
                        end: text.len() as u32,
                        kind: crate::types::AnnotationKind::math(false),
                    });
                }
            }
            continue;
        }

        let run_text = text_without_note_markers(run);
        if run_text.is_empty() {
            continue;
        }

        let start = text.len() as u32;
        text.push_str(&run_text);
        let end = text.len() as u32;

        if run.bold {
            annotations.push(builder::bold(start, end));
        }
        if run.italic {
            annotations.push(builder::italic(start, end));
        }
        if run.underline {
            annotations.push(builder::underline(start, end));
        }
        if run.strikethrough {
            annotations.push(builder::strikethrough(start, end));
        }
        if run.subscript {
            annotations.push(builder::subscript(start, end));
        }
        if run.superscript {
            annotations.push(builder::superscript(start, end));
        }
        if let Some(sz) = run.font_size {
            let pts = sz as f64 / 2.0;
            let value = if pts.fract() == 0.0 {
                format!("{}pt", pts as u32)
            } else {
                format!("{:.1}pt", pts)
            };
            annotations.push(builder::font_size(start, end, &value));
        }
        if let Some(ref color_val) = run.font_color {
            annotations.push(builder::color(start, end, &format!("#{}", color_val)));
        }
        if run.highlight.is_some() {
            annotations.push(builder::highlight(start, end));
        }
        if let Some(ref url) = run.hyperlink_url {
            annotations.push(builder::link(start, end, url, None));
        }
    }

    merge_adjacent_annotations(&mut annotations);

    (text, annotations, math_formulas)
}

/// Push a `FootnoteRef` element for each note reference, in reading order.
fn push_note_refs(
    builder: &mut InternalDocumentBuilder,
    note_refs: Option<&Vec<crate::extraction::docx::parser::NoteRef>>,
    page: u32,
) {
    for note_ref in note_refs.into_iter().flatten() {
        let key = note_key(note_ref.note_type, &note_ref.id);
        builder.push_footnote_ref(&note_ref.id, &key, Some(page));
    }
}

/// A copy of the table whose cells carry no `[^n]` note literals: the references of a table are
/// emitted as `FootnoteRef` elements after it, and a cell cannot hold the element.
fn table_without_note_markers(
    table: &crate::extraction::docx::parser::Table,
) -> crate::extraction::docx::parser::Table {
    let mut table = table.clone();
    for run in table
        .rows
        .iter_mut()
        .flat_map(|row| row.cells.iter_mut())
        .flat_map(|cell| cell.paragraphs.iter_mut())
        .flat_map(|paragraph| paragraph.runs.iter_mut())
    {
        if !run.note_marker_ranges.is_empty() {
            run.text = text_without_note_markers(run).into_owned();
            run.note_marker_ranges.clear();
        }
    }
    table
}

/// The run's text without its `[^id]` note literals, whose references are emitted as
/// `FootnoteRef` elements: the renderers write the marker, numbered to match the definitions.
fn text_without_note_markers(run: &crate::extraction::docx::parser::Run) -> std::borrow::Cow<'_, str> {
    if run.note_marker_ranges.is_empty() {
        return std::borrow::Cow::Borrowed(&run.text);
    }
    let mut kept = String::with_capacity(run.text.len());
    let mut from = 0;
    for range in &run.note_marker_ranges {
        kept.push_str(&run.text[from..range.start]);
        from = range.end;
    }
    kept.push_str(&run.text[from..]);
    std::borrow::Cow::Owned(kept)
}

/// Merge adjacent or overlapping annotations of the same kind.
///
/// When consecutive DOCX runs have the same formatting (e.g. bold), each run produces
/// its own annotation. Without merging, the markdown renderer would close and immediately
/// reopen markers, producing `**text1****text2**` instead of `**text1text2**`.
fn merge_adjacent_annotations(annotations: &mut Vec<crate::types::TextAnnotation>) {
    use crate::types::document_structure::AnnotationKind;

    if annotations.len() < 2 {
        return;
    }

    /// Check if two annotation kinds are the same for merging purposes.
    /// Simple kinds match by discriminant; Link kinds match if they have the same URL.
    fn same_kind_for_merge(a: &AnnotationKind, b: &AnnotationKind) -> bool {
        match (a, b) {
            (AnnotationKind::Bold, AnnotationKind::Bold)
            | (AnnotationKind::Italic, AnnotationKind::Italic)
            | (AnnotationKind::Underline, AnnotationKind::Underline)
            | (AnnotationKind::Strikethrough, AnnotationKind::Strikethrough)
            | (AnnotationKind::Subscript, AnnotationKind::Subscript)
            | (AnnotationKind::Superscript, AnnotationKind::Superscript)
            | (AnnotationKind::Highlight, AnnotationKind::Highlight)
            | (AnnotationKind::Code, AnnotationKind::Code) => true,
            (
                AnnotationKind::Link {
                    url: url_a,
                    title: title_a,
                },
                AnnotationKind::Link {
                    url: url_b,
                    title: title_b,
                },
            ) => url_a == url_b && title_a == title_b,
            _ => false,
        }
    }

    fn is_mergeable(kind: &AnnotationKind) -> bool {
        matches!(
            kind,
            AnnotationKind::Bold
                | AnnotationKind::Italic
                | AnnotationKind::Underline
                | AnnotationKind::Strikethrough
                | AnnotationKind::Subscript
                | AnnotationKind::Superscript
                | AnnotationKind::Highlight
                | AnnotationKind::Code
                | AnnotationKind::Link { .. }
        )
    }

    let kind_key = |kind: &AnnotationKind| -> u8 {
        match kind {
            AnnotationKind::Bold => 0,
            AnnotationKind::Italic => 1,
            AnnotationKind::Underline => 2,
            AnnotationKind::Strikethrough => 3,
            AnnotationKind::Subscript => 4,
            AnnotationKind::Superscript => 5,
            AnnotationKind::Highlight => 6,
            AnnotationKind::Code => 7,
            AnnotationKind::Link { .. } => 8,
            _ => 255,
        }
    };

    annotations.sort_by(|a, b| kind_key(&a.kind).cmp(&kind_key(&b.kind)).then(a.start.cmp(&b.start)));

    let mut merged = Vec::with_capacity(annotations.len());
    let mut i = 0;
    while i < annotations.len() {
        let mut ann = annotations[i].clone();
        if is_mergeable(&ann.kind) {
            let mut j = i + 1;
            while j < annotations.len()
                && same_kind_for_merge(&annotations[j].kind, &ann.kind)
                && annotations[j].start <= ann.end
            {
                ann.end = ann.end.max(annotations[j].end);
                j += 1;
            }
            merged.push(ann);
            i = j;
        } else {
            merged.push(ann);
            i += 1;
        }
    }

    *annotations = merged;
}

type DocxParseResult = (
    String,
    Vec<Table>,
    Option<Vec<PageBoundary>>,
    Vec<crate::extraction::docx::drawing::Drawing>,
    // 1-based page number per drawing, index-aligned with the drawings vec. ~keep
    Vec<usize>,
    AHashMap<String, String>,
    // Images of headers, footers and notes.
    Vec<crate::extraction::docx::parser::PartImage>,
    InternalDocument,
);

/// Parse DOCX document content and extract text, tables, page boundaries, drawings, image
/// relationships, and an `InternalDocument`.
///
/// `inject_placeholders` is threaded into both `extract_text_with_boundaries` (controls
/// whether `![…](image)` links appear in the markdown text) and `build_internal_document`
/// (controls whether `Image` elements are added to the returned `InternalDocument`).
fn parse_docx_core(
    content: &[u8],
    output_format: crate::core::config::OutputFormat,
    inject_placeholders: bool,
    mut budget: SecurityBudget,
    limits: crate::security::SecurityLimits,
    parse_options: crate::extraction::docx::parser::ParseOptions,
    cancel: Option<&CancellationToken>,
) -> crate::error::Result<DocxParseResult> {
    check_cancelled(cancel)?;
    let (mut doc, hyperlinks) =
        crate::extraction::docx::parser::parse_document_with_options(content, &mut budget, &limits, parse_options)?;
    check_cancelled(cancel)?;
    // `is_markdown` gates `to_markdown()` vs. `to_plain_text()` for the flat text; DocTags takes
    // the markdown branch because it wants the same rendered shape. It no longer has any bearing
    // on image page numbers: those come from `Document::drawing_page_numbers()`, walked from the
    // parsed elements. The placeholders `to_markdown` writes are all the same `![alt](image)`
    // target, so they never could identify an individual image (GH#1546). ~keep
    let (text, page_boundaries) = doc.extract_text_with_boundaries(
        matches!(
            output_format,
            crate::core::config::OutputFormat::Markdown | crate::core::config::OutputFormat::DocTags
        ),
        inject_placeholders,
    );
    check_cancelled(cancel)?;

    let table_page_nums = doc.table_page_numbers();
    let (tables, mut table_annotations): (Vec<Table>, Vec<_>) = doc
        .tables
        .iter()
        .enumerate()
        .map(|(idx, table)| {
            let page_number = table_page_nums.get(idx).copied().unwrap_or(1) as u32;
            convert_docx_table(&doc, table, page_number)
        })
        .unzip();

    let page_boundaries = if page_boundaries.len() > 1 || !text.trim().is_empty() {
        Some(page_boundaries)
    } else {
        None
    };

    check_cancelled(cancel)?;
    let mut internal_doc =
        build_internal_document(&doc, &hyperlinks, inject_placeholders, &tables, &mut table_annotations);
    if !doc.revisions.is_empty() {
        internal_doc.revisions = Some(std::mem::take(&mut doc.revisions));
    }
    if !doc.warnings.is_empty() {
        internal_doc
            .processing_warnings
            .extend(std::mem::take(&mut doc.warnings));
    }
    // Must run before the `mem::take` below: `drawing_page_numbers` sizes its result off
    // `self.drawings.len()`, so taking `doc.drawings` first left it building against an
    // already-emptied vec, always returning `[]` and defaulting every image to page 1 (GH#1546). ~keep
    let drawing_page_nums = doc.drawing_page_numbers();
    let drawings = std::mem::take(&mut doc.drawings);
    let image_rels = std::mem::take(&mut doc.image_relationships);
    let part_images = std::mem::take(&mut doc.part_images);
    check_cancelled(cancel)?;
    Ok((
        text,
        tables,
        page_boundaries,
        drawings,
        drawing_page_nums,
        image_rels,
        part_images,
        internal_doc,
    ))
}

/// The parsed properties part `name`: the default when the package has none, `None` when it
/// cannot be read or parsed. A part over a security limit is an error.
fn read_properties<R: std::io::Read + std::io::Seek, T: Default>(
    package: &mut Package<R>,
    name: &str,
    parse: fn(&str) -> crate::error::Result<T>,
) -> crate::error::Result<Option<T>> {
    match package.read_member_to_string(name) {
        Ok(Some(xml)) => Ok(parse(&xml).ok()),
        Ok(None) => Ok(Some(T::default())),
        Err(error @ crate::error::XbergError::Security { .. }) => Err(error),
        Err(_) => Ok(None),
    }
}

/// Where one drawing sits among the extracted images.
struct DrawingPlacement {
    source_path: Option<String>,
    image_index: u32,
    page_number: Option<u32>,
}

/// The bytes of the image in the package `member`, read once however many drawings show it and
/// shared between them. `None` when it is missing, too large or larger than it declares.
fn read_image_member<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    member: &str,
    read_members: &mut AHashMap<String, Option<Bytes>>,
    limits: &SecurityLimits,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> Option<Bytes> {
    if let Some(image_data) = read_members.get(member) {
        return image_data.clone();
    }
    let mut image_data = None;
    if let Ok(mut file) = archive.by_name(member) {
        if file.size() > limits.max_content_size as u64 {
            crate::core::diagnostics::push_warning(
                warnings,
                "docx",
                format!("{member} is larger than the configured max_content_size; the image was not read"),
            );
            read_members.insert(member.to_string(), None);
            return None;
        }
        // `file.size()` is the ZIP central directory's *declared* uncompressed size,
        // which the archive's author chooses freely; the `zip` crate puts no `Take` on
        // the decompressed side, so a member forging a small declared size while
        // carrying a large deflate stream inflates without bound here. Bound the read
        // by the declared size (already checked against `max_content_size` above)
        // and drop any member that yields more bytes than it declared.
        // GHSA-85w9-wqcq-x48r. ~keep
        let declared_size = file.size();
        let mut data = Vec::with_capacity(usize::try_from(declared_size).unwrap_or(0));
        let mut bounded = std::io::Read::take(&mut file, declared_size.saturating_add(1));
        if std::io::Read::read_to_end(&mut bounded, &mut data).is_ok()
            && u64::try_from(data.len()).unwrap_or(u64::MAX) <= declared_size
        {
            image_data = Some(Bytes::from(data));
        }
    }
    read_members.insert(member.to_string(), image_data.clone());
    image_data
}

/// The extracted form of one drawing, reading its image from the package `member` when given.
fn drawing_image<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    drawing: &crate::extraction::docx::drawing::Drawing,
    placement: DrawingPlacement,
    member: Option<&str>,
    read_members: &mut AHashMap<String, Option<Bytes>>,
    limits: &SecurityLimits,
    warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> ExtractedImage {
    let DrawingPlacement {
        source_path,
        image_index,
        page_number,
    } = placement;
    let image_data = member.and_then(|member| read_image_member(archive, member, read_members, limits, warnings));

    let (data, format, width, height) = if let Some(data) = image_data {
        let format = crate::extraction::image_format::detect_image_format(&data);
        let emus_per_px = crate::extraction::docx::EMUS_PER_PIXEL_96DPI;
        let (w, h) = drawing
            .extent
            .as_ref()
            .map(|e| {
                (
                    Some(u32::try_from(e.cx.max(0) / emus_per_px).unwrap_or(0)),
                    Some(u32::try_from(e.cy.max(0) / emus_per_px).unwrap_or(0)),
                )
            })
            .unwrap_or((None, None));
        (data, format, w, h)
    } else {
        let format = source_path
            .as_ref()
            .and_then(|p| p.rsplit('.').next())
            .map(|ext| Cow::Owned(ext.to_lowercase()))
            .unwrap_or(Cow::Borrowed("png"));
        (Bytes::new(), format, None, None)
    };

    let (image_kind, kind_confidence) =
        crate::extraction::image_kind::classify_extracted(&data, format.as_ref(), width, height, limits);

    ExtractedImage {
        data,
        format,
        image_index,
        page_number,
        width,
        height,
        colorspace: None,
        bits_per_component: None,
        is_mask: false,
        description: drawing_alt_text(drawing),
        ocr_result: None,
        bounding_box: None,
        source_path,
        image_kind: Some(image_kind),
        kind_confidence: Some(kind_confidence),
        cluster_id: None,
        caption: None,
        qr_codes: Vec::new(),
    }
}

impl Plugin for DocxExtractor {
    fn name(&self) -> &str {
        "docx-extractor"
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

/// Convert parsed DOCX table to Xberg Table struct with markdown representation.
///
/// # Arguments
/// * `docx_table` - The parsed DOCX table
/// * `page_number` - 1-based page number the table appears on
///
/// Resolve each table cell's paragraph style into the sparse list `Table::cell_styles` carries.
///
/// Only cells that declare a style produce an entry, and an entry is kept only when the style
/// resolves to an outline level or a display name -- a cell styled `Normal` adds nothing. Grid
/// positions come from `Table::to_cell_style_grid`, which lays out `gridSpan`/`vMerge` exactly
/// as the text grid does, so a style always lands on the cell whose text it belongs to (GH#1587).
fn resolve_table_cell_styles(
    doc: &crate::extraction::docx::parser::Document,
    table: &crate::extraction::docx::parser::Table,
) -> Vec<crate::types::TableCellStyle> {
    let mut resolved = Vec::new();
    for (row_idx, row) in table.to_cell_style_grid().iter().enumerate() {
        for (col_idx, style_id) in row.iter().enumerate() {
            let Some(style_id) = style_id else { continue };
            let heading_level = doc.resolve_heading_level(style_id);
            let style_name = doc.resolve_style_name(style_id);
            if heading_level.is_none() && style_name.is_none() {
                continue;
            }
            resolved.push(crate::types::TableCellStyle {
                row: row_idx as u32,
                col: col_idx as u32,
                heading_level,
                style_name,
            });
        }
    }
    resolved
}

/// # Returns
/// * `Table` - Converted table with cells and markdown representation
#[cfg(test)]
fn convert_docx_table_to_table(
    doc: &crate::extraction::docx::parser::Document,
    docx_table: &crate::extraction::docx::parser::Table,
    page_number: u32,
) -> Table {
    convert_docx_table(doc, docx_table, page_number).0
}

/// The converted table and its encoded cell equations and scripts, which the element
/// builder attaches to the table element without rendering the grid again.
fn convert_docx_table(
    doc: &crate::extraction::docx::parser::Document,
    docx_table: &crate::extraction::docx::parser::Table,
    page_number: u32,
) -> (Table, Vec<crate::types::TableCellAnnotation>) {
    // Same grid as the element builder's Table arm above, and the same reason: a
    // gridSpan/vMerge cell must appear once, not cloned per covered column/row
    // (xberg-io/xberg#1549). ~keep
    let (cells, annotations) =
        crate::rendering::table_math::split_cell_grid(docx_table.to_markdown_cell_grid_with_annotations());
    let columns = docx_table
        .declares_header_row()
        .then(|| cells.first().cloned())
        .flatten();

    let table = Table {
        columns,
        cells,
        page_number,
        bounding_box: None,
        cell_styles: resolve_table_cell_styles(doc, docx_table),
        ..Default::default()
    };
    (table, annotations)
}

impl DocxExtractor {
    /// Extract a DOCX package held in shared bytes, which the parse tasks clone without copying.
    async fn extract_owned(
        &self,
        content: Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        tracing::debug!("extract_docx: starting");

        let cancel = config.runtime.cancel_token.as_ref();
        check_cancelled(cancel)?;
        let output_format = if config.images.as_ref().is_some_and(|i| i.extract_images) {
            crate::core::config::OutputFormat::Markdown
        } else {
            config.output_format.clone()
        };

        let inject_placeholders = config.images.as_ref().map(|i| i.inject_placeholders).unwrap_or(true);
        let budget = SecurityBudget::from_config(config);
        let limits = config.security_limits.clone().unwrap_or_default();
        // Hidden text and comment bodies are left out while parsing, so every output the
        // parsed document feeds (text, markdown, elements, pages) agrees on them.
        let parse_options =
            crate::extraction::docx::parser::ParseOptions::from_content_filter(config.content_filter.as_ref());
        let (text, tables, page_boundaries, drawings, drawing_page_nums, image_rels, part_images, mut internal_doc) = {
            #[cfg(async_native)]
            if let Some(runtime) = crate::core::runtime::current_global_runtime() {
                let parse_content = content.clone();
                let parse_limits = limits.clone();
                crate::core::runtime::run_blocking(&runtime, cancel, move |cancel| {
                    parse_docx_core(
                        &parse_content,
                        output_format,
                        inject_placeholders,
                        budget,
                        parse_limits,
                        parse_options,
                        cancel,
                    )
                })
                .await?
            } else {
                parse_docx_core(
                    &content,
                    output_format,
                    inject_placeholders,
                    budget,
                    limits.clone(),
                    parse_options,
                    cancel,
                )?
            }

            #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
            parse_docx_core(
                &content,
                output_format,
                inject_placeholders,
                budget,
                limits.clone(),
                parse_options,
                cancel,
            )?
        };

        check_cancelled(cancel)?;
        // A second, independent open of the bytes `parse_docx_core` read: it is checked against
        // the same limits here rather than relying on the order of the two.
        let open_package =
            |content: Bytes, limits: &crate::security::SecurityLimits| Package::open(Cursor::new(content), limits);
        let mut package = {
            #[cfg(async_native)]
            if crate::core::batch_mode::is_batch_mode()
                && let Some(runtime) = crate::core::runtime::current_global_runtime()
            {
                let package_content = content.clone();
                let package_limits = limits.clone();
                crate::core::runtime::run_blocking(&runtime, cancel, move |_| {
                    open_package(package_content, &package_limits)
                })
                .await?
            } else {
                open_package(content.clone(), &limits)?
            }

            #[cfg(any(not(feature = "tokio-runtime"), target_arch = "wasm32"))]
            open_package(content.clone(), &limits)?
        };

        let mut metadata_map = AHashMap::new();
        let mut parsed_keywords: Option<Vec<String>> = None;
        let mut docx_core_properties = None;
        let mut docx_app_properties = None;
        let mut docx_custom_properties: Option<std::collections::HashMap<String, serde_json::Value>> = None;

        if let Some(core) = read_properties(
            &mut package,
            "docProps/core.xml",
            office_metadata::parse_core_properties,
        )? {
            if let Some(ref title) = core.title {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::TITLE),
                    serde_json::Value::String(title.clone()),
                );
            }
            if let Some(ref creator) = core.creator {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::AUTHORS),
                    serde_json::Value::Array(vec![serde_json::Value::String(creator.clone())]),
                );
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::CREATED_BY),
                    serde_json::Value::String(creator.clone()),
                );
            }
            if let Some(ref subject) = core.subject {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::SUBJECT),
                    serde_json::Value::String(subject.clone()),
                );
            }
            if let Some(ref keywords) = core.keywords {
                parsed_keywords = Some(
                    keywords
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                );
            }
            if let Some(ref description) = core.description {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::DESCRIPTION),
                    serde_json::Value::String(description.clone()),
                );
            }
            if let Some(ref modified_by) = core.last_modified_by {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::MODIFIED_BY),
                    serde_json::Value::String(modified_by.clone()),
                );
            }
            if let Some(ref created) = core.created {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::CREATED_AT),
                    serde_json::Value::String(created.clone()),
                );
            }
            if let Some(ref modified) = core.modified {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::MODIFIED_AT),
                    serde_json::Value::String(modified.clone()),
                );
            }
            if let Some(ref revision) = core.revision {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::REVISION),
                    serde_json::Value::String(revision.clone()),
                );
            }
            if let Some(ref category) = core.category {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::CATEGORY),
                    serde_json::Value::String(category.clone()),
                );
            }
            if let Some(ref content_status) = core.content_status {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::CONTENT_STATUS),
                    serde_json::Value::String(content_status.clone()),
                );
            }
            if let Some(ref language) = core.language {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::LANGUAGE),
                    serde_json::Value::String(language.clone()),
                );
            }
            docx_core_properties = Some(core);
        }

        if let Some(app) = read_properties(
            &mut package,
            "docProps/app.xml",
            office_metadata::parse_docx_app_properties,
        )? {
            if let Some(pages) = app.pages {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::PAGE_COUNT),
                    serde_json::Value::Number(pages.into()),
                );
            }
            if let Some(words) = app.words {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::WORD_COUNT),
                    serde_json::Value::Number(words.into()),
                );
            }
            if let Some(chars) = app.characters {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::CHARACTER_COUNT),
                    serde_json::Value::Number(chars.into()),
                );
            }
            if let Some(lines) = app.lines {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::LINE_COUNT),
                    serde_json::Value::Number(lines.into()),
                );
            }
            if let Some(paragraphs) = app.paragraphs {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::PARAGRAPH_COUNT),
                    serde_json::Value::Number(paragraphs.into()),
                );
            }
            if let Some(ref template) = app.template {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::TEMPLATE),
                    serde_json::Value::String(template.clone()),
                );
            }
            if let Some(ref company) = app.company {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::COMPANY),
                    serde_json::Value::String(company.clone()),
                );
            }
            if let Some(time) = app.total_time {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::TOTAL_EDITING_TIME_MINUTES),
                    serde_json::Value::Number(time.into()),
                );
            }
            if let Some(ref application) = app.application {
                metadata_map.insert(
                    Cow::Borrowed(metadata_keys::APPLICATION),
                    serde_json::Value::String(application.clone()),
                );
            }
            // #230: DocSecurity was parsed into `app.doc_security` and then only ever
            // reachable as an opaque integer buried in the format-specific metadata.
            // Surface both the raw value and the decoded ECMA-376 flags so a consumer
            // can tell a read-only-recommended or password-protected document apart
            // without knowing the bit layout.
            if let Some(raw) = app.doc_security {
                metadata_map.insert(
                    Cow::Borrowed(office_metadata::app_properties::DOC_SECURITY_KEY),
                    serde_json::Value::Number(raw.into()),
                );
                for (key, value) in office_metadata::app_properties::decode_doc_security_flags(raw) {
                    metadata_map.insert(Cow::Borrowed(key), serde_json::Value::Bool(value));
                }
            }
            docx_app_properties = Some(app);
        }

        if let Some(custom) = read_properties(
            &mut package,
            "docProps/custom.xml",
            office_metadata::parse_custom_properties,
        )? {
            for (key, value) in &custom {
                metadata_map.insert(
                    Cow::Owned([metadata_keys::CUSTOM_PREFIX, key.as_str()].concat()),
                    value.clone(),
                );
            }
            docx_custom_properties = Some(custom);
        }

        let page_structure = if let Some(boundaries) = page_boundaries {
            let total_count = boundaries.len();
            Some(PageStructure {
                total_count: total_count as u32,
                unit_type: PageUnitType::Page,
                boundaries,
                pages: (1..=total_count)
                    .map(|page_num| PageInfo {
                        number: page_num as u32,
                        title: None,
                        dimensions: None,
                        image_count: None,
                        table_count: None,
                        hidden: None,
                        is_blank: None,
                        has_vector_graphics: false,
                    })
                    .collect(),
            })
        } else {
            None
        };

        let extract_image_data = config.needs_image_data();
        let mut extracted_images = Vec::with_capacity(drawings.len());
        // Package members already listed, so that a header, footer or note adds each other
        // member once.
        let mut listed_members = ahash::AHashSet::new();
        let mut read_members = AHashMap::new();
        for (idx, drawing) in drawings.iter().enumerate() {
            let source_path = drawing.image_ref.as_ref().and_then(|rid| image_rels.get(rid)).cloned();
            // Relationships in `word/_rels/document.xml.rels` resolve relative to `word/`. An
            // in-bounds `..` (e.g. `../media/image1.png`, the normal shape for an image that
            // lives at the package root) is legitimate and must resolve; only a `..` that pops
            // past the package root is rejected. A leading `/` re-roots to the package root.
            let member = source_path
                .as_deref()
                .and_then(|target| crate::security::resolve_container_entry("word", target).ok());
            // Taken from the parsed element list, not by searching rendered markdown for a
            // placeholder: `to_markdown` renders every drawing to the same `![alt](image)`
            // target, so the per-image key this used to look for never existed and every image
            // fell through to page 1 (GH#1546). The element walk is also independent of
            // `inject_placeholders`, which suppresses those placeholders entirely. ~keep
            let page_number = Some(drawing_page_nums.get(idx).copied().unwrap_or(1) as u32);
            extracted_images.push(drawing_image(
                package.archive_mut(),
                drawing,
                DrawingPlacement {
                    source_path,
                    image_index: idx as u32,
                    page_number,
                },
                member.as_deref().filter(|_| extract_image_data),
                &mut read_members,
                &limits,
                &mut internal_doc.processing_warnings,
            ));
            listed_members.extend(member);
        }
        // Headers and footers repeat over pages and notes have no page of their own.
        use crate::extraction::docx::parser::PartOrigin;
        for image in part_images {
            // An image goes with its header or footer: a filter that drops the text drops it too.
            let filtered_out = config.content_filter.as_ref().is_some_and(|filter| match image.origin {
                PartOrigin::Header => !filter.include_headers,
                PartOrigin::Footer => !filter.include_footers,
                PartOrigin::Note => false,
            });
            if filtered_out || !listed_members.insert(image.path.clone()) {
                continue;
            }
            let image_index = extracted_images.len() as u32;
            extracted_images.push(drawing_image(
                package.archive_mut(),
                &image.drawing,
                DrawingPlacement {
                    source_path: Some(image.target),
                    image_index,
                    page_number: None,
                },
                extract_image_data.then_some(image.path.as_str()),
                &mut read_members,
                &limits,
                &mut internal_doc.processing_warnings,
            ));
        }

        let page_contents = {
            // The page tables are a second copy of every table the document already holds, so
            // they are built only when the pipeline reads them; a page still knows which pages
            // hold a table. ~keep
            let table_pages: Vec<u32> = tables.iter().map(|table| table.page_number).collect();
            let arc_tables: Vec<Arc<Table>> = if config.needs_page_tables() {
                tables.into_iter().map(Arc::new).collect()
            } else {
                Vec::new()
            };

            if let Some(ref ps) = page_structure
                && !ps.boundaries.is_empty()
            {
                let boundaries = &ps.boundaries;
                let mut pages = Vec::with_capacity(boundaries.len());
                for boundary in boundaries {
                    let page_num = boundary.page_number;
                    let page_text = if boundary.byte_start < text.len() {
                        let mut start = boundary.byte_start.min(text.len());
                        while start < text.len() && !text.is_char_boundary(start) {
                            start += 1;
                        }
                        let mut end = boundary.byte_end.min(text.len());
                        while end > start && !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        crate::extraction::docx::parser::trim_blank_lines(&text[start..end]).to_string()
                    } else {
                        String::new()
                    };

                    let page_tables: Vec<Arc<Table>> = arc_tables
                        .iter()
                        .filter(|t| t.page_number == page_num)
                        .cloned()
                        .collect();

                    let page_image_indices: Vec<u32> = extracted_images
                        .iter()
                        .enumerate()
                        .filter(|(_, i)| i.page_number == Some(page_num))
                        .map(|(i, _)| i as u32)
                        .collect();

                    let is_blank = page_text.chars().filter(|c| !c.is_whitespace()).count() < 3
                        && !table_pages.contains(&page_num)
                        && page_image_indices.is_empty();

                    pages.push(PageContent {
                        page_number: page_num,
                        content: page_text,
                        tables: page_tables,
                        image_indices: page_image_indices,
                        image_preprocessing: None,
                        hierarchy: None,
                        is_blank: Some(is_blank),
                        layout_regions: Vec::new(),
                        speaker_notes: None,
                        section_name: None,
                        sheet_name: None,
                        ocr_confidence: None,
                        native_content: None,
                        geometry: None,
                        viewports: Vec::new(),
                    });
                }
                Some(pages)
            } else {
                let is_blank = text.chars().filter(|c| !c.is_whitespace()).count() < 3;
                Some(vec![PageContent {
                    page_number: 1,
                    content: text,
                    tables: arc_tables,
                    // As on the paged path, an image without a page is listed on none.
                    image_indices: extracted_images
                        .iter()
                        .enumerate()
                        .filter(|(_, image)| image.page_number.is_some())
                        .map(|(index, _)| index as u32)
                        .collect(),
                    image_preprocessing: None,
                    hierarchy: None,
                    is_blank: Some(is_blank),
                    layout_regions: Vec::new(),
                    speaker_notes: None,
                    section_name: None,
                    sheet_name: None,
                    ocr_confidence: None,
                    native_content: None,
                    geometry: None,
                    viewports: Vec::new(),
                }])
            }
        };
        internal_doc.prebuilt_pages = page_contents;

        let meta_title: Option<String> = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::TITLE))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_subject: Option<String> = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::SUBJECT))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_authors: Option<Vec<String>> =
            metadata_map
                .remove(&Cow::Borrowed(metadata_keys::AUTHORS))
                .and_then(|v| {
                    v.as_array()
                        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
                });
        let meta_created_by = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::CREATED_BY))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_modified_by = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::MODIFIED_BY))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_created_at = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::CREATED_AT))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_modified_at = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::MODIFIED_AT))
            .and_then(|v| v.as_str().map(|s| s.to_string()));
        let meta_language = metadata_map
            .remove(&Cow::Borrowed(metadata_keys::LANGUAGE))
            .and_then(|v| v.as_str().map(|s| s.to_string()));

        internal_doc.metadata = Metadata {
            title: meta_title,
            subject: meta_subject,
            authors: meta_authors,
            keywords: parsed_keywords,
            language: meta_language,
            created_by: meta_created_by,
            modified_by: meta_modified_by,
            pages: page_structure,
            format: Some(FormatMetadata::Docx(Box::new(DocxMetadata {
                core_properties: docx_core_properties,
                app_properties: docx_app_properties,
                custom_properties: docx_custom_properties,
            }))),
            additional: metadata_map,
            ..Default::default()
        };
        if let Some(raw) = &meta_created_at {
            set_created_date(&mut internal_doc.metadata, raw);
        }
        if let Some(raw) = &meta_modified_at {
            set_modified_date(&mut internal_doc.metadata, raw);
        }

        if let Some(ref filter) = config.content_filter {
            internal_doc.apply_furniture_filter(filter);
        }

        internal_doc.images = extracted_images;
        internal_doc.mime_type = mime_type.to_string();

        if config.max_archive_depth > 0 {
            let (children, embed_warnings) = crate::extraction::ooxml_embedded::extract_ooxml_embedded_objects(
                &content,
                "word/embeddings/",
                "docx",
                config,
            )
            .await;
            if !children.is_empty() {
                internal_doc.children = Some(children);
            }
            internal_doc.processing_warnings.extend(embed_warnings);
        }

        tracing::debug!(element_count = internal_doc.elements.len(), "extract_docx: complete");

        Ok(internal_doc)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for DocxExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        check_cancelled(config.runtime.cancel_token.as_ref())?;
        self.extract_owned(crate::core::io::owned_or_copy(None, content), mime_type, config)
            .await
    }

    async fn extract_shared(
        &self,
        content: Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        check_cancelled(config.runtime.cancel_token.as_ref())?;
        self.extract_owned(content, mime_type, config).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[cfg_attr(feature = "otel", tracing::instrument(
        skip(self, path, config),
        fields(
            { crate::telemetry::conventions::EXTRACTOR_NAME } = self.name(),
        )
    ))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let content = open_shared(path, config.runtime.cancel_token.as_ref()).await?;
        self.extract_owned(content, mime_type, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "application/vnd.ms-word.document.macroEnabled.12",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.template",
            "application/vnd.ms-word.template.macroEnabled.12",
        ]
    }

    fn priority(&self) -> i32 {
        50
    }
}

#[cfg(test)]
mod final_view_tests;

#[cfg(test)]
mod list_kind_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::config::extraction::ImageExtractionConfig;
    use crate::types::document_structure::NodeContent;

    #[tokio::test]
    async fn test_docx_extractor_plugin_interface() {
        let extractor = DocxExtractor::new();
        assert_eq!(extractor.name(), "docx-extractor");
        assert_eq!(extractor.version(), env!("CARGO_PKG_VERSION"));
        assert_eq!(extractor.priority(), 50);
        assert_eq!(extractor.supported_mime_types().len(), 4);
    }

    #[tokio::test]
    async fn test_docx_extractor_supports_docx() {
        let extractor = DocxExtractor::new();
        assert!(
            extractor
                .supported_mime_types()
                .contains(&"application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        );
    }

    #[tokio::test]
    async fn test_docx_extractor_default() {
        let extractor = DocxExtractor;
        assert_eq!(extractor.name(), "docx-extractor");
    }

    #[tokio::test]
    async fn test_docx_extractor_initialize_shutdown() {
        let extractor = DocxExtractor::new();
        assert!(extractor.initialize().is_ok());
        assert!(extractor.shutdown().is_ok());
    }

    #[test]
    fn test_convert_docx_table_to_table() {
        use crate::extraction::docx::parser::{Paragraph, Run, Table as DocxTable, TableCell, TableRow};

        let mut table = DocxTable::new();

        let mut header_row = TableRow::default();
        let mut cell1 = TableCell::default();
        let mut para1 = Paragraph::new();
        para1.add_run(Run::new("Name".to_string()));
        cell1.paragraphs.push(para1);
        header_row.cells.push(cell1);

        let mut cell2 = TableCell::default();
        let mut para2 = Paragraph::new();
        para2.add_run(Run::new("Age".to_string()));
        cell2.paragraphs.push(para2);
        header_row.cells.push(cell2);

        table.rows.push(header_row);

        let mut data_row = TableRow::default();
        let mut cell3 = TableCell::default();
        let mut para3 = Paragraph::new();
        para3.add_run(Run::new("Alice".to_string()));
        cell3.paragraphs.push(para3);
        data_row.cells.push(cell3);

        let mut cell4 = TableCell::default();
        let mut para4 = Paragraph::new();
        para4.add_run(Run::new("30".to_string()));
        cell4.paragraphs.push(para4);
        data_row.cells.push(cell4);

        table.rows.push(data_row);

        let doc = crate::extraction::docx::parser::Document::default();
        let result = convert_docx_table_to_table(&doc, &table, 1);

        assert_eq!(result.page_number, 1);
        assert_eq!(result.cells.len(), 2);
        assert_eq!(result.cells[0], vec!["Name", "Age"]);
        assert_eq!(result.cells[1], vec!["Alice", "30"]);
        let markdown = crate::table_to_markdown(&result);
        assert!(markdown.contains("| Name | Age |"));
        assert!(markdown.contains("| Alice | 30 |"));
    }

    /// GH#1587: a `Heading2` paragraph in a table cell reached consumers as anonymous cell
    /// text. The cell text must stay bare -- prefixing it with `##` would put a markdown
    /// heading inside a table cell -- so the style travels beside it in `cell_styles`. ~keep
    #[test]
    fn should_report_a_heading_styled_table_cell_in_cell_styles() {
        use crate::extraction::docx::parser::{Document, Paragraph, Run, Table as DocxTable, TableCell, TableRow};

        let mut banner_row = TableRow::default();
        let mut banner_cell = TableCell::default();
        let mut banner_para = Paragraph::new();
        banner_para.add_run(Run::new("Cell Section".to_string()));
        banner_para.style = Some("Heading2".to_string());
        banner_cell.paragraphs.push(banner_para);
        banner_row.cells.push(banner_cell);

        let mut plain_row = TableRow::default();
        let mut plain_cell = TableCell::default();
        let mut plain_para = Paragraph::new();
        plain_para.add_run(Run::new("left".to_string()));
        plain_cell.paragraphs.push(plain_para);
        plain_row.cells.push(plain_cell);

        let mut table = DocxTable::new();
        table.rows.push(banner_row);
        table.rows.push(plain_row);

        let doc = Document::default();
        let result = convert_docx_table_to_table(&doc, &table, 1);

        assert_eq!(
            result.cells[0][0], "Cell Section",
            "cell text must stay bare, with no heading markers"
        );
        assert_eq!(
            result.cell_styles.len(),
            1,
            "only the styled cell should produce an entry"
        );
        let style = &result.cell_styles[0];
        assert_eq!((style.row, style.col), (0, 0));
        assert_eq!(
            style.heading_level,
            Some(2),
            "Heading2 must resolve to outline level 2 even with no StyleCatalog"
        );

        let unstyled = convert_docx_table_to_table(&doc, &DocxTable::new(), 1);
        assert!(
            unstyled.cell_styles.is_empty(),
            "a table with no styled cells must not gain entries"
        );
    }

    /// A DOCX ZIP holding exactly the given parts.
    fn docx_package(parts: &[(&str, &str)]) -> Vec<u8> {
        let parts: Vec<(&str, &[u8])> = parts
            .iter()
            .map(|(path, content)| (*path, content.as_bytes()))
            .collect();
        docx_package_of_bytes(&parts)
    }

    #[test]
    fn should_share_the_bytes_of_an_image_member_read_twice() {
        let package = docx_package_of_bytes(&[("word/media/image1.png", b"image".as_slice())]);
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(package)).expect("archive");
        let mut read_members = AHashMap::new();
        let limits = SecurityLimits::default();
        let mut warnings = Vec::new();
        let mut read = || {
            read_image_member(
                &mut archive,
                "word/media/image1.png",
                &mut read_members,
                &limits,
                &mut warnings,
            )
        };

        let first = read().expect("member");
        let second = read().expect("member");

        assert_eq!(first.as_ref(), b"image");
        assert_eq!(first.as_ptr(), second.as_ptr());
    }

    fn docx_package_of_bytes(parts: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();
        for (path, content) in parts {
            zip.start_file(*path, options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    const PART_NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;

    /// A paragraph holding one picture, described by `alt`, whose image is the relationship `id`.
    fn picture_paragraph(id: &str, alt: &str) -> String {
        format!(
            r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="9525" cy="9525"/><wp:docPr id="1" name="Picture 1" descr="{alt}"/><a:graphic><a:graphicData><a:blip r:embed="{id}"/></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
        )
    }

    fn rels_part(relationships: &[(&str, &str, &str)]) -> String {
        let entries: String = relationships
            .iter()
            .map(|(id, kind, target)| format!(r#"<Relationship Id="{id}" Type="{REL_NS}/{kind}" Target="{target}"/>"#))
            .collect();
        format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{entries}</Relationships>"#
        )
    }

    async fn extract_with_images(data: &[u8]) -> InternalDocument {
        let config = ExtractionConfig {
            images: Some(crate::core::config::extraction::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        DocxExtractor::new()
            .extract_content(data, DOCX_MIME, &config)
            .await
            .unwrap()
    }

    fn warning_messages(document: &InternalDocument) -> Vec<&str> {
        document
            .processing_warnings
            .iter()
            .map(|warning| &*warning.message)
            .collect()
    }

    #[tokio::test]
    async fn an_external_image_is_not_read_and_warns_once() {
        let document = format!(
            "<w:document {PART_NS}><w:body>{}{}</w:body></w:document>",
            picture_paragraph("rId1", "first"),
            picture_paragraph("rId1", "second")
        );
        let rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_NS}/image" Target="media/image1.png" TargetMode="External"/></Relationships>"#
        );
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/_rels/document.xml.rels", &rels),
            // A member the target would name if it were taken for a package path.
            ("word/media/image1.png", "not to be read"),
        ]);

        let extracted = extract_with_images(&data).await;

        assert_eq!(extracted.images.len(), 2);
        for image in &extracted.images {
            assert!(image.data.is_empty());
            assert_eq!(image.source_path, None);
        }
        assert_eq!(
            warning_messages(&extracted),
            vec!["A drawing links an image outside the document; the image was not read"]
        );
    }

    #[tokio::test]
    async fn a_malformed_styles_part_keeps_the_text_and_warns_once() {
        let document =
            format!("<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:body></w:document>");
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/styles.xml", "<w:styles xmlns:w=\"urn:w\"><w:style"),
        ]);

        let extracted = extract_with_images(&data).await;

        let texts: Vec<&str> = extracted.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, vec!["Body"]);
        let warnings = warning_messages(&extracted);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("word/styles.xml could not be read; styles were ignored: "),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn a_malformed_relationships_part_warns_once() {
        let document =
            format!("<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:body></w:document>");
        let data = docx_package(&[
            ("word/document.xml", &document),
            (
                "word/_rels/document.xml.rels",
                "<Relationships><Relationship Id=\"rId1\"",
            ),
        ]);

        let extracted = extract_with_images(&data).await;

        let warnings = warning_messages(&extracted);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("word/_rels/document.xml.rels is not well-formed"),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn an_unreadable_comments_part_keeps_the_text_and_warns_once() {
        let document =
            format!("<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:body></w:document>");
        let data = docx_package_of_bytes(&[
            ("word/document.xml", document.as_bytes()),
            // Not UTF-8, so the member cannot be read as XML text.
            ("word/comments.xml", &[b'<', 0xC3, 0x28]),
        ]);

        let extracted = extract_with_images(&data).await;

        let texts: Vec<&str> = extracted.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, vec!["Body"]);
        assert_eq!(
            warning_messages(&extracted),
            vec!["word/comments.xml could not be read; it was ignored"]
        );
    }

    #[tokio::test]
    async fn a_malformed_settings_part_keeps_the_text_and_warns_once() {
        let document =
            format!("<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p></w:body></w:document>");
        let settings = format!("<w:settings {PART_NS}><w:zoom></w:settings>");
        let data = docx_package(&[("word/document.xml", &document), ("word/settings.xml", &settings)]);

        let extracted = extract_with_images(&data).await;

        let texts: Vec<&str> = extracted.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(texts, vec!["Body"]);
        let warnings = warning_messages(&extracted);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].starts_with("word/settings.xml is not well-formed; its settings were ignored: "),
            "{warnings:?}"
        );
    }

    #[tokio::test]
    async fn header_and_footer_images_follow_the_content_filter() {
        use crate::core::config::ContentFilterConfig;
        let document = format!(
            r#"<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rId1"/><w:footerReference w:type="default" r:id="rId2"/></w:sectPr></w:body></w:document>"#
        );
        let document_rels = rels_part(&[("rId1", "header", "header1.xml"), ("rId2", "footer", "footer1.xml")]);
        let header = format!("<w:hdr {PART_NS}>{}</w:hdr>", picture_paragraph("rId1", "logo"));
        let header_rels = rels_part(&[("rId1", "image", "media/logo.png")]);
        let footer = format!(
            "<w:ftr {PART_NS}>{}{}</w:ftr>",
            picture_paragraph("rId1", "logo"),
            picture_paragraph("rId2", "seal")
        );
        let footer_rels = rels_part(&[("rId1", "image", "media/logo.png"), ("rId2", "image", "media/seal.png")]);
        let footnotes = format!(
            r#"<w:footnotes {PART_NS}><w:footnote w:id="1">{}</w:footnote></w:footnotes>"#,
            picture_paragraph("rId1", "note")
        );
        let footnotes_rels = rels_part(&[("rId1", "image", "media/note.png")]);
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/_rels/document.xml.rels", &document_rels),
            ("word/header1.xml", &header),
            ("word/_rels/header1.xml.rels", &header_rels),
            ("word/footer1.xml", &footer),
            ("word/_rels/footer1.xml.rels", &footer_rels),
            ("word/footnotes.xml", &footnotes),
            ("word/_rels/footnotes.xml.rels", &footnotes_rels),
            ("word/media/logo.png", "logo bytes"),
            ("word/media/seal.png", "seal bytes"),
            ("word/media/note.png", "note bytes"),
        ]);
        let filtered = |include_headers, include_footers| {
            Some(ContentFilterConfig {
                include_headers,
                include_footers,
                ..Default::default()
            })
        };
        let all = vec!["media/logo.png", "media/seal.png", "media/note.png"];

        for (content_filter, expected) in [
            (None, all.clone()),
            (filtered(true, true), all),
            (filtered(true, false), vec!["media/logo.png", "media/note.png"]),
            // The footer's copy of the header's image is still listed.
            (
                filtered(false, true),
                vec!["media/logo.png", "media/seal.png", "media/note.png"],
            ),
            (filtered(false, false), vec!["media/note.png"]),
        ] {
            let config = ExtractionConfig {
                content_filter: content_filter.clone(),
                ..Default::default()
            };
            let extracted = DocxExtractor::new()
                .extract_content(&data, DOCX_MIME, &config)
                .await
                .unwrap();

            let paths: Vec<&str> = extracted
                .images
                .iter()
                .filter_map(|image| image.source_path.as_deref())
                .collect();
            assert_eq!(paths, expected, "{content_filter:?}");
        }
    }

    #[tokio::test]
    async fn an_external_header_image_is_not_listed_and_warns_once() {
        let document = format!(
            r#"<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rId1"/></w:sectPr></w:body></w:document>"#
        );
        let document_rels = rels_part(&[("rId1", "header", "header1.xml")]);
        let header = format!("<w:hdr {PART_NS}>{}</w:hdr>", picture_paragraph("rId1", "logo"));
        let header_rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_NS}/image" Target="media/logo.png" TargetMode="External"/></Relationships>"#
        );
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/_rels/document.xml.rels", &document_rels),
            ("word/header1.xml", &header),
            ("word/_rels/header1.xml.rels", &header_rels),
            // A member the target would name if it were taken for a package path.
            ("word/media/logo.png", "not to be read"),
        ]);

        let extracted = extract_with_images(&data).await;

        assert_eq!(extracted.images.len(), 0);
        assert_eq!(
            warning_messages(&extracted),
            vec!["A drawing links an image outside the document; the image was not read"]
        );
    }

    #[tokio::test]
    async fn an_image_of_a_note_referenced_only_from_a_deleted_row_is_not_listed() {
        let document = format!(
            r#"<w:document {PART_NS}><w:body><w:tbl><w:tr><w:trPr><w:del w:id="9" w:author="A"/></w:trPr><w:tc><w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:tc></w:tr><w:tr><w:tc><w:p><w:r><w:t>Kept</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#
        );
        let footnotes = format!(
            r#"<w:footnotes {PART_NS}><w:footnote w:id="1">{}</w:footnote></w:footnotes>"#,
            picture_paragraph("rId1", "note")
        );
        let footnotes_rels = rels_part(&[("rId1", "image", "media/note.png")]);
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/footnotes.xml", &footnotes),
            ("word/_rels/footnotes.xml.rels", &footnotes_rels),
            ("word/media/note.png", "note bytes"),
        ]);

        let extracted = extract_with_images(&data).await;

        assert_eq!(extracted.images.len(), 0);
    }

    #[tokio::test]
    async fn an_image_whose_deletion_is_tracked_is_not_listed() {
        let picture = picture_paragraph("rId1", "old logo");
        let run = picture.trim_start_matches("<w:p>").trim_end_matches("</w:p>");
        let document = format!(
            r#"<w:document {PART_NS}><w:body><w:p><w:r><w:t>Kept</w:t></w:r><w:del w:id="9" w:author="A">{run}</w:del></w:p>{}</w:body></w:document>"#,
            picture_paragraph("rId2", "new logo")
        );
        let document_rels = rels_part(&[("rId1", "image", "media/old.png"), ("rId2", "image", "media/new.png")]);
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/_rels/document.xml.rels", &document_rels),
            ("word/media/old.png", "old bytes"),
            ("word/media/new.png", "new bytes"),
        ]);

        let extracted = extract_with_images(&data).await;

        let paths: Vec<Option<&str>> = extracted
            .images
            .iter()
            .map(|image| image.source_path.as_deref())
            .collect();
        assert_eq!(paths, vec![Some("media/new.png")]);
    }

    #[tokio::test]
    async fn header_and_footnote_images_follow_the_body_images_once_per_member() {
        let document = format!(
            r#"<w:document {PART_NS}><w:body>{}<w:sectPr><w:headerReference w:type="default" r:id="rId2"/><w:headerReference w:type="first" r:id="rId3"/><w:titlePg/></w:sectPr></w:body></w:document>"#,
            picture_paragraph("rId1", "body")
        );
        let document_rels = rels_part(&[
            ("rId1", "image", "media/body.png"),
            ("rId2", "header", "header1.xml"),
            ("rId3", "header", "header2.xml"),
        ]);
        let header1 = format!(
            "<w:hdr {PART_NS}>{}{}</w:hdr>",
            picture_paragraph("rId1", "repeated body"),
            picture_paragraph("rId2", "logo")
        );
        let header1_rels = rels_part(&[("rId1", "image", "media/body.png"), ("rId2", "image", "media/logo.png")]);
        let header2 = format!("<w:hdr {PART_NS}>{}</w:hdr>", picture_paragraph("rId1", "second logo"));
        let header2_rels = rels_part(&[("rId1", "image", "media/logo.png")]);
        let footnotes = format!(
            r#"<w:footnotes {PART_NS}><w:footnote w:id="1">{}</w:footnote></w:footnotes>"#,
            picture_paragraph("rId1", "note")
        );
        let footnotes_rels = rels_part(&[("rId1", "image", "media/note.png")]);
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/_rels/document.xml.rels", &document_rels),
            ("word/header1.xml", &header1),
            ("word/_rels/header1.xml.rels", &header1_rels),
            ("word/header2.xml", &header2),
            ("word/_rels/header2.xml.rels", &header2_rels),
            ("word/footnotes.xml", &footnotes),
            ("word/_rels/footnotes.xml.rels", &footnotes_rels),
            ("word/media/body.png", "body bytes"),
            ("word/media/logo.png", "logo bytes"),
            ("word/media/note.png", "note bytes"),
        ]);

        let extracted = extract_with_images(&data).await;

        let images: Vec<(u32, Option<&str>, &[u8])> = extracted
            .images
            .iter()
            .map(|image| (image.image_index, image.source_path.as_deref(), &image.data[..]))
            .collect();
        assert_eq!(
            images,
            vec![
                (0, Some("media/body.png"), &b"body bytes"[..]),
                (1, Some("media/logo.png"), &b"logo bytes"[..]),
                (2, Some("media/note.png"), &b"note bytes"[..]),
            ]
        );
        let pages = extracted.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages[0].image_indices, vec![0]);
    }

    #[tokio::test]
    async fn a_header_image_is_on_no_page_of_a_document_without_body_text() {
        let document = format!(
            r#"<w:document {PART_NS}><w:body><w:p/><w:sectPr><w:headerReference w:type="default" r:id="rId2"/></w:sectPr></w:body></w:document>"#
        );
        let document_rels = rels_part(&[("rId2", "header", "header1.xml")]);
        let header = format!("<w:hdr {PART_NS}>{}</w:hdr>", picture_paragraph("rId1", "logo"));
        let header_rels = rels_part(&[("rId1", "image", "media/logo.png")]);
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/_rels/document.xml.rels", &document_rels),
            ("word/header1.xml", &header),
            ("word/_rels/header1.xml.rels", &header_rels),
            ("word/media/logo.png", "logo bytes"),
        ]);

        let extracted = extract_with_images(&data).await;

        assert_eq!(extracted.images.len(), 1);
        let pages = extracted.prebuilt_pages.as_ref().unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].image_indices, Vec::<u32>::new());
    }

    /// Helper: build a minimal DOCX ZIP in memory with given document.xml content.
    fn build_test_docx(document_xml: &str) -> Vec<u8> {
        build_test_docx_with_parts(document_xml, None, None, None, None, None, None)
    }

    /// Helper: build a DOCX ZIP with optional parts.
    fn build_test_docx_with_parts(
        document_xml: &str,
        styles_xml: Option<&str>,
        footnotes_xml: Option<&str>,
        endnotes_xml: Option<&str>,
        header_xml: Option<&str>,
        footer_xml: Option<&str>,
        rels_xml: Option<&str>,
    ) -> Vec<u8> {
        use std::io::Write;
        // A lone header or footer part is shown by a default reference from the body section.
        let mut files: Vec<(&str, &str)> = Vec::new();
        if header_xml.is_some() {
            files.push(("word/header1.xml", ""));
        }
        if footer_xml.is_some() {
            files.push(("word/footer1.xml", ""));
        }
        let (document_owned, rels_owned);
        let (document_xml, rels_xml) = if rels_xml.is_none() && !files.is_empty() {
            document_owned = with_default_hf_sect(document_xml);
            rels_owned = hf_rels(&files);
            (document_owned.as_str(), Some(rels_owned.as_str()))
        } else {
            (document_xml, rels_xml)
        };
        let buf = Vec::new();
        let cursor = std::io::Cursor::new(buf);
        let mut zip = zip::ZipWriter::new(cursor);
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();

        let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(content_types.as_bytes()).unwrap();

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document_xml.as_bytes()).unwrap();

        if let Some(styles) = styles_xml {
            zip.start_file("word/styles.xml", options).unwrap();
            zip.write_all(styles.as_bytes()).unwrap();
        }

        if let Some(fn_xml) = footnotes_xml {
            zip.start_file("word/footnotes.xml", options).unwrap();
            zip.write_all(fn_xml.as_bytes()).unwrap();
        }

        if let Some(en_xml) = endnotes_xml {
            zip.start_file("word/endnotes.xml", options).unwrap();
            zip.write_all(en_xml.as_bytes()).unwrap();
        }

        if let Some(h_xml) = header_xml {
            zip.start_file("word/header1.xml", options).unwrap();
            zip.write_all(h_xml.as_bytes()).unwrap();
        }

        if let Some(f_xml) = footer_xml {
            zip.start_file("word/footer1.xml", options).unwrap();
            zip.write_all(f_xml.as_bytes()).unwrap();
        }

        if let Some(rels) = rels_xml {
            zip.start_file("word/_rels/document.xml.rels", options).unwrap();
            zip.write_all(rels.as_bytes()).unwrap();
        }

        zip.finish().unwrap().into_inner()
    }

    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    /// Relationships declaring each `word/header*.xml` / `word/footer*.xml` file, with the
    /// file stem (`header1`) as the relationship id.
    fn hf_rels(files: &[(&str, &str)]) -> String {
        let mut rels = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
        );
        for (path, _) in files {
            let target = path.trim_start_matches("word/");
            let stem = target.trim_end_matches(".xml");
            let kind = if stem.starts_with("header") { "header" } else { "footer" };
            rels.push_str(&format!(
                r#"<Relationship Id="{stem}" Type="{REL_NS}/{kind}" Target="{target}"/>"#
            ));
        }
        rels.push_str("</Relationships>");
        rels
    }

    /// The `w:sectPr` for a section naming `header1` and `footer1` as its default parts.
    const DEFAULT_HF_SECT: &str =
        r#"<w:headerReference w:type="default" r:id="header1"/><w:footerReference w:type="default" r:id="footer1"/>"#;

    /// Close `document_xml`'s body with a section whose `w:sectPr` holds `sect_inner`.
    fn with_sect(document_xml: &str, sect_inner: &str) -> String {
        document_xml.replace(
            "</w:body>",
            &format!(r#"<w:sectPr xmlns:r="{REL_NS}">{sect_inner}</w:sectPr></w:body>"#),
        )
    }

    fn with_default_hf_sect(document_xml: &str) -> String {
        with_sect(document_xml, DEFAULT_HF_SECT)
    }

    /// Helper: build a DOCX ZIP from `word/document.xml` plus an arbitrary list of
    /// additional package parts (path, content). Unlike [`build_test_docx_with_parts`],
    /// this isn't limited to one header/footer/rels part — used for synthetic
    /// fixtures needing several header/footer parts (#83), `word/comments.xml`
    /// (#82), or a custom `word/_rels/document.xml.rels`.
    fn build_test_docx_with_files(document_xml: &str, extra_files: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let buf = Vec::new();
        let cursor = std::io::Cursor::new(buf);
        let mut zip = zip::ZipWriter::new(cursor);
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();

        let content_types = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#;
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(content_types.as_bytes()).unwrap();

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document_xml.as_bytes()).unwrap();

        for (path, xml) in extra_files {
            zip.start_file(*path, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }

        zip.finish().unwrap().into_inner()
    }

    /// Helper: a DOCX whose body section holds `sect_inner` and whose relationships declare
    /// every header/footer file in `files` (settings and other parts pass through unchanged).
    fn build_hf_docx(document_xml: &str, sect_inner: &str, files: &[(&str, &str)]) -> Vec<u8> {
        let document = with_sect(document_xml, sect_inner);
        let hf_files: Vec<(&str, &str)> = files
            .iter()
            .copied()
            .filter(|(path, _)| path.starts_with("word/header") || path.starts_with("word/footer"))
            .collect();
        let rels = hf_rels(&hf_files);
        let mut all = files.to_vec();
        all.push(("word/_rels/document.xml.rels", rels.as_str()));
        build_test_docx_with_files(&document, &all)
    }

    /// `crate::core::batch_mode` is itself gated on `tokio-runtime`
    /// (`core/mod.rs:31`), so without this cfg the whole lib test target fails to COMPILE
    /// under `--no-default-features --features office` with E0433, not merely fail at run
    /// time.
    /// The page copy of a table is built only for a config that reads it (pages, chunking,
    /// element output, redaction); a page without it still knows it holds a table, so a table-only
    /// page is not blank.
    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn should_build_page_tables_only_for_a_config_that_reads_them() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#;
        let data = build_test_docx(xml);
        let mime_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        let pages = |config: ExtractionConfig| {
            let data = data.clone();
            async move {
                let doc = DocxExtractor::new()
                    .extract_content(&data, mime_type, &config)
                    .await
                    .unwrap();
                assert_eq!(doc.tables.len(), 1);
                doc.prebuilt_pages.expect("pages are always prebuilt")
            }
        };
        let requested = |config: ExtractionConfig| ExtractionConfig {
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ..config
        };

        let unrequested = pages(ExtractionConfig::default()).await;
        assert!(unrequested[0].tables.is_empty());
        assert_eq!(unrequested[0].is_blank, Some(false), "a table-only page is not blank");
        for config in [
            requested(ExtractionConfig::default()),
            ExtractionConfig {
                result_format: crate::types::ResultFormat::ElementBased,
                ..Default::default()
            },
        ] {
            let built = pages(config).await;
            assert_eq!(built[0].tables.len(), 1);
            assert_eq!(built[0].tables[0].cells[0][0], "A");
        }
    }

    #[cfg(feature = "tokio-runtime")]
    #[tokio::test]
    async fn should_match_single_extraction_in_batch_mode() {
        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            include_document_structure: true,
            ..Default::default()
        };
        let mime_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

        let single = extractor.extract_content(&data, mime_type, &config).await.unwrap();
        let batch = crate::core::batch_mode::with_batch_mode(extractor.extract_content(&data, mime_type, &config))
            .await
            .unwrap();

        assert_eq!(
            serde_json::to_value(batch).unwrap(),
            serde_json::to_value(single).unwrap(),
            "batch-mode ownership changes must preserve the exact internal document"
        );
    }

    #[cfg(async_native)]
    #[test]
    fn docx_queues_on_a_shared_worker_and_honors_typed_cancellation() {
        use crate::core::runtime::{global_runtime, poll_with_blocking_worker_held};

        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let mime_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        for (cancel_before, cancel_worker) in [(false, false), (true, false), (false, true)] {
            let token = CancellationToken::new();
            if cancel_before {
                token.cancel();
            }
            let config = ExtractionConfig {
                runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
                max_archive_depth: 0,
                ..Default::default()
            };
            let read = extractor.extract_content(&data, mime_type, &config);
            let (queued, entered, result) = poll_with_blocking_worker_held(global_runtime().unwrap(), read, || {
                if cancel_worker {
                    token.cancel();
                }
            });
            assert_eq!(queued, !cancel_before);
            assert_eq!(entered, !cancel_before);
            if cancel_before || cancel_worker {
                assert!(matches!(result, Err(crate::XbergError::Cancelled)));
            } else {
                assert!(result.unwrap().revisions.is_some());
            }
        }
    }

    #[cfg(async_native)]
    #[test]
    fn direct_docx_reads_from_the_only_foreign_blocking_worker_complete() {
        use std::time::Duration;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();
        let task = runtime.spawn_blocking(move || {
            handle.block_on(async {
                let data = build_test_docx(TRACK_CHANGES_XML);
                let extractor = DocxExtractor::new();
                let mime_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
                let config = ExtractionConfig {
                    max_archive_depth: 0,
                    ..Default::default()
                };
                let read = || extractor.extract_content(&data, mime_type, &config);
                for result in [
                    tokio::time::timeout(Duration::from_secs(5), read()).await,
                    tokio::time::timeout(Duration::from_secs(5), crate::core::batch_mode::with_batch_mode(read()))
                        .await,
                ] {
                    let doc = result.expect("direct DOCX read waited on its own worker").unwrap();
                    assert!(doc.revisions.is_some());
                }
            });
        });
        runtime.block_on(task).unwrap();
    }

    #[cfg(async_native)]
    #[test]
    fn should_parse_inline_without_tokio_and_check_cancellation_before_parsing() {
        use futures::executor::block_on;

        let extractor = DocxExtractor::new();
        let mime_type = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        let data = build_test_docx(TRACK_CHANGES_XML);
        let document = block_on(extractor.extract_content(&data, mime_type, &ExtractionConfig::default())).unwrap();
        assert!(document.revisions.is_some());

        let cancel = CancellationToken::new();
        cancel.cancel();
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(cancel),
            ..Default::default()
        };
        let result = block_on(extractor.extract_content(b"invalid ZIP", mime_type, &config));
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[cfg(async_native)]
    #[test]
    fn should_return_an_error_when_a_blocking_docx_worker_panics() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let result = runtime.block_on(crate::core::runtime::run_blocking(
            runtime.handle(),
            None,
            |_| -> Result<()> { panic!("DOCX worker panic marker") },
        ));
        assert!(
            matches!(&result, Err(crate::XbergError::Other(text))
                if text == "internal error in blocking task: DOCX worker panic marker"),
            "{result:?}"
        );
    }

    #[cfg(async_native)]
    #[test]
    fn should_report_docx_worker_shutdown_as_cancellation() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let handle = runtime.handle().clone();
        drop(runtime);
        let result = futures::executor::block_on(crate::core::runtime::run_blocking(&handle, None, |_| Ok(())));
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[tokio::test]
    async fn test_full_extraction_with_headings_paragraphs() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>Document Title</w:t></w:r></w:p>
    <w:p><w:r><w:t>First paragraph content.</w:t></w:r></w:p>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Section One</w:t></w:r></w:p>
    <w:p><w:r><w:t>Section one body text.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("Document Title"),
            "Title should be present: {}",
            result.content
        );
        assert!(
            result.content.contains("Section One"),
            "Heading1 should be present: {}",
            result.content
        );
        assert!(result.content.contains("First paragraph content."));
        assert!(result.content.contains("Section one body text."));

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        use crate::types::NodeContent;
        let headings: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| matches!(n.content, NodeContent::Heading { .. }))
            .collect();
        assert!(!headings.is_empty(), "Should have heading nodes in DocumentStructure");
    }

    #[tokio::test]
    async fn test_full_extraction_with_formatting() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:rPr><w:b/></w:rPr><w:t>Bold text</w:t></w:r>
      <w:r><w:t> and </w:t></w:r>
      <w:r><w:rPr><w:i/></w:rPr><w:t>italic text</w:t></w:r>
      <w:r><w:t> and </w:t></w:r>
      <w:r><w:rPr><w:u/></w:rPr><w:t>underlined text</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.content.contains("Bold text"), "Bold: {}", result.content);
        assert!(result.content.contains("italic text"), "Italic: {}", result.content);
        assert!(
            result.content.contains("underlined text"),
            "Underline: {}",
            result.content
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        let all_annotations: Vec<_> = doc.nodes.iter().flat_map(|n| &n.annotations).collect();
        assert!(
            all_annotations
                .iter()
                .any(|a| a.kind == crate::types::document_structure::AnnotationKind::Bold),
            "Should have bold annotation"
        );
        assert!(
            all_annotations
                .iter()
                .any(|a| a.kind == crate::types::document_structure::AnnotationKind::Italic),
            "Should have italic annotation"
        );
        assert!(
            all_annotations
                .iter()
                .any(|a| a.kind == crate::types::document_structure::AnnotationKind::Underline),
            "Should have underline annotation"
        );
    }

    #[tokio::test]
    async fn should_keep_italic_of_bold_italic_run_in_djot_issue_4712() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t xml:space="preserve">plain </w:t></w:r>
      <w:r><w:rPr><w:b/></w:rPr><w:t>bold</w:t></w:r>
      <w:r><w:rPr><w:b/><w:color w:val="FF0000"/></w:rPr><w:t>red</w:t></w:r>
      <w:r><w:t xml:space="preserve"> </w:t></w:r>
      <w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">bold </w:t></w:r>
      <w:r><w:rPr><w:b/><w:color w:val="FF0000"/></w:rPr><w:t>red</w:t></w:r>
      <w:r><w:t xml:space="preserve"> </w:t></w:r>
      <w:r><w:rPr><w:b/><w:i/><w:color w:val="0000FF"/></w:rPr><w:t>bolditalicblue</w:t></w:r>
      <w:r><w:t xml:space="preserve"> end</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let internal = extract_docx_internal_document(&build_test_docx(document_xml)).await;

        use crate::core::config::OutputFormat;
        let djot = crate::extraction::derive::derive_extraction_result(internal.clone(), false, OutputFormat::Djot);
        let djot = djot.formatted_content.as_deref().unwrap_or(&djot.content);
        assert_eq!(djot.trim(), "plain *boldred* *bold red* *_bolditalicblue_* end");

        let markdown =
            crate::extraction::derive::derive_extraction_result(internal.clone(), false, OutputFormat::Markdown);
        let markdown = markdown.formatted_content.as_deref().unwrap_or(&markdown.content);
        assert_eq!(
            markdown.trim(),
            "plain **boldred** **bold red** **_bolditalicblue_** end"
        );

        let html = crate::extraction::derive::derive_extraction_result(internal, false, OutputFormat::Html);
        let html = html.formatted_content.as_deref().unwrap_or(&html.content);
        assert_eq!(
            html.trim(),
            "<p>plain <strong>boldred</strong> <strong>bold red</strong> <strong><em>bolditalicblue</em></strong> end</p>"
        );
    }

    #[tokio::test]
    async fn test_docx_inject_placeholders_true() {
        let drawing_xml = r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                             xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                             xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                             xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                             xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <w:r>
            <w:drawing>
              <wp:inline>
                <wp:extent cx="914400" cy="457200"/>
                <wp:docPr id="1" name="Picture 1" descr="A test image"/>
                <a:graphic>
                  <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                    <pic:pic>
                      <pic:blipFill>
                        <a:blip r:embed="rId5"/>
                      </pic:blipFill>
                    </pic:pic>
                  </a:graphicData>
                </a:graphic>
              </wp:inline>
            </w:drawing>
          </w:r>
        </w:p>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
</Relationships>"#;

        let document_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    {}
  </w:body>
</w:document>"#,
            drawing_xml
        );

        let data = build_test_docx_with_parts(&document_xml, None, None, None, None, None, Some(rels_xml));
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            images: Some(crate::core::config::extraction::ImageExtractionConfig {
                extract_images: false,
                inject_placeholders: true,
                ..Default::default()
            }),
            include_document_structure: true,
            ..Default::default()
        };

        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("Extraction failed");

        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Markdown,
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        let has_image = doc.nodes.iter().any(|n| matches!(n.content, NodeContent::Image { .. }));
        assert!(
            has_image,
            "Image node should be present when inject_placeholders is true"
        );

        let formatted = result
            .formatted_content
            .as_ref()
            .expect("Formatted content should be present");
        assert!(
            formatted.contains("![A test image](media/image1.png)"),
            "Markdown should contain image placeholder. Content: {}",
            formatted
        );
    }

    #[tokio::test]
    async fn test_docx_inject_placeholders_false() {
        let drawing_xml = r#"<w:p xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                             xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                             xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                             xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                             xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
          <w:r>
            <w:drawing>
              <wp:inline>
                <wp:extent cx="914400" cy="457200"/>
                <wp:docPr id="1" name="Picture 1" descr="A test image"/>
                <a:graphic>
                  <a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
                    <pic:pic>
                      <pic:blipFill>
                        <a:blip r:embed="rId5"/>
                      </pic:blipFill>
                    </pic:pic>
                  </a:graphicData>
                </a:graphic>
              </wp:inline>
            </w:drawing>
          </w:r>
        </w:p>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
</Relationships>"#;

        let document_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Before image</w:t></w:r></w:p>
    {}
    <w:p><w:r><w:t>After image</w:t></w:r></w:p>
  </w:body>
</w:document>"#,
            drawing_xml
        );

        let data = build_test_docx_with_parts(&document_xml, None, None, None, None, None, Some(rels_xml));
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                extract_images: false,
                inject_placeholders: false,
                ..Default::default()
            }),
            include_document_structure: true,
            ..Default::default()
        };

        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("Extraction failed");

        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Markdown,
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        let has_image = doc.nodes.iter().any(|n| matches!(n.content, NodeContent::Image { .. }));
        assert!(
            !has_image,
            "Image node should NOT be present when inject_placeholders is false"
        );

        let formatted = result
            .formatted_content
            .as_ref()
            .expect("Formatted content should be present");
        assert!(
            !formatted.contains("![A test image](media/image1.png)"),
            "Markdown should NOT contain image placeholder. Content: {}",
            formatted
        );
        assert!(result.content.contains("Before image"));
        assert!(result.content.contains("After image"));
    }

    #[tokio::test]
    async fn test_full_extraction_with_headers_footers() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Body content here.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>Page Header</w:t></w:r></w:p>
</w:hdr>"#;

        let footer_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>Page Footer</w:t></w:r></w:p>
</w:ftr>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, Some(header_xml), Some(footer_xml), None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("Body content here."),
            "Body: {}",
            result.content
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        use crate::types::ContentLayer;
        let header_nodes: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| n.content_layer == ContentLayer::Header)
            .collect();
        assert!(!header_nodes.is_empty(), "Should have header layer nodes");
        let footer_nodes: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| n.content_layer == ContentLayer::Footer)
            .collect();
        assert!(!footer_nodes.is_empty(), "Should have footer layer nodes");
    }

    #[tokio::test]
    async fn header_and_footer_text_renders_only_when_the_content_filter_includes_it() {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Body content here.</w:t></w:r></w:p></w:body>
</w:document>"#;
        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>Page Header</w:t></w:r></w:p>
</w:hdr>"#;
        let footer_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>Page Footer</w:t></w:r></w:p>
</w:ftr>"#;
        let data = build_test_docx_with_parts(document_xml, None, None, None, Some(header_xml), Some(footer_xml), None);
        let mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        for format in [OutputFormat::Markdown, OutputFormat::Plain] {
            for filter in [
                None,
                Some(ContentFilterConfig::default()),
                Some(ContentFilterConfig {
                    include_headers: true,
                    include_footers: true,
                    ..Default::default()
                }),
                Some(ContentFilterConfig {
                    include_headers: true,
                    ..Default::default()
                }),
            ] {
                let config = ExtractionConfig {
                    content_filter: filter.clone(),
                    ..Default::default()
                };
                let internal = DocxExtractor::new()
                    .extract_content(&data, mime, &config)
                    .await
                    .unwrap();
                let content =
                    crate::extraction::derive::derive_extraction_result(internal, false, format.clone()).content;
                let (header, footer) = filter
                    .as_ref()
                    .map_or((false, false), |f| (f.include_headers, f.include_footers));
                assert!(content.contains("Body content here."), "{content}");
                assert_eq!(
                    content.contains("Page Header"),
                    header,
                    "{format:?} {filter:?}: {content}"
                );
                assert_eq!(
                    content.contains("Page Footer"),
                    footer,
                    "{format:?} {filter:?}: {content}"
                );
            }
        }
    }

    fn hf_part(root: &str, text: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:{root} xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:{root}>"#
        )
    }

    const HF_BODY_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Body content here.</w:t></w:r></w:p></w:body>
</w:document>"#;

    const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

    #[tokio::test]
    async fn a_header_paragraph_spelling_a_cell_grid_keeps_the_header_table() {
        use crate::core::config::ContentFilterConfig;
        let header = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>[["X"]]</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>X</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:hdr>"#;
        let data = build_hf_docx(HF_BODY_XML, DEFAULT_HF_SECT, &[("word/header1.xml", header)]);
        let config = ExtractionConfig {
            content_filter: Some(ContentFilterConfig {
                include_headers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let internal = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &config)
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal,
            false,
            crate::core::config::OutputFormat::Plain,
        );
        assert_eq!(result.tables.len(), 1, "{:?}", result.tables);
        assert_eq!(result.tables[0].cells, vec![vec!["X".to_string()]]);
    }

    #[tokio::test]
    async fn header_footer_and_comment_scripts_render_as_the_body_writes_them_gh3505() {
        use crate::core::config::ContentFilterConfig;
        const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        let runs = concat!(
            r#"<w:r><w:t xml:space="preserve">10</w:t></w:r>"#,
            r#"<w:r><w:rPr><w:vertAlign w:val="superscript"/></w:rPr><w:t>9</w:t></w:r>"#,
            r#"<w:r><w:t xml:space="preserve"> H</w:t></w:r>"#,
            r#"<w:r><w:rPr><w:vertAlign w:val="subscript"/></w:rPr><w:t>2</w:t></w:r>"#,
            r#"<w:r><w:t>O</w:t></w:r>"#,
        );
        let header = format!(
            r#"<w:hdr xmlns:w="{W}"><w:p><w:r><w:t>Head</w:t></w:r></w:p><w:p>{runs}</w:p><w:tbl><w:tr><w:tc><w:p>{runs}</w:p></w:tc></w:tr></w:tbl></w:hdr>"#
        );
        let footer = format!(r#"<w:ftr xmlns:w="{W}"><w:p>{runs}</w:p></w:ftr>"#);
        let comments = format!(
            r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="A"><w:p>{runs}</w:p></w:comment></w:comments>"#
        );
        let body = format!(
            r#"<w:document xmlns:w="{W}"><w:body><w:p><w:r><w:t>Body</w:t></w:r><w:r><w:commentReference w:id="0"/></w:r></w:p></w:body></w:document>"#
        );
        let data = build_hf_docx(
            &body,
            DEFAULT_HF_SECT,
            &[
                ("word/header1.xml", header.as_str()),
                ("word/footer1.xml", footer.as_str()),
                ("word/comments.xml", comments.as_str()),
            ],
        );
        for escape_markdown in [false, true] {
            let config = ExtractionConfig {
                escape_markdown,
                content_filter: Some(ContentFilterConfig {
                    include_headers: true,
                    include_footers: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut internal = DocxExtractor::new()
                .extract_content(&data, DOCX_MIME, &config)
                .await
                .unwrap();
            internal.escape_markdown = escape_markdown;
            let content = crate::rendering::render_markdown(&internal);
            let scripts = "10<sup>9</sup> H<sub>2</sub>O";
            let lines: Vec<_> = content.lines().filter(|line| line.contains("<sup>")).collect();
            assert_eq!(
                lines,
                [
                    format!("Head {scripts}"),
                    format!("| {scripts} |"),
                    scripts.to_string(),
                    format!("    {scripts}"),
                ],
                "escape {escape_markdown}: {content}"
            );
            assert!(!content.contains('~'), "{content}");
        }
    }

    #[tokio::test]
    async fn header_footer_and_comment_underline_and_strikethrough_render_as_the_body_writes_them_gh3541() {
        use crate::core::config::ContentFilterConfig;
        const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        let runs = concat!(
            r#"<w:r><w:t xml:space="preserve">a </w:t></w:r>"#,
            r#"<w:r><w:rPr><w:u w:val="single"/></w:rPr><w:t>u</w:t></w:r>"#,
            r#"<w:r><w:t xml:space="preserve"> </w:t></w:r>"#,
            r#"<w:r><w:rPr><w:strike/></w:rPr><w:t>s</w:t></w:r>"#,
        );
        let header = format!(
            r#"<w:hdr xmlns:w="{W}"><w:p><w:r><w:t>Head</w:t></w:r></w:p><w:p>{runs}</w:p><w:tbl><w:tr><w:tc><w:p>{runs}</w:p></w:tc></w:tr></w:tbl></w:hdr>"#
        );
        let footer = format!(r#"<w:ftr xmlns:w="{W}"><w:p>{runs}</w:p></w:ftr>"#);
        let comments = format!(
            r#"<w:comments xmlns:w="{W}"><w:comment w:id="0" w:author="A"><w:p>{runs}</w:p></w:comment></w:comments>"#
        );
        let body = format!(
            r#"<w:document xmlns:w="{W}"><w:body><w:p><w:r><w:t>Body</w:t></w:r><w:r><w:commentReference w:id="0"/></w:r></w:p></w:body></w:document>"#
        );
        let data = build_hf_docx(
            &body,
            DEFAULT_HF_SECT,
            &[
                ("word/header1.xml", header.as_str()),
                ("word/footer1.xml", footer.as_str()),
                ("word/comments.xml", comments.as_str()),
            ],
        );
        for escape_markdown in [false, true] {
            let config = ExtractionConfig {
                escape_markdown,
                content_filter: Some(ContentFilterConfig {
                    include_headers: true,
                    include_footers: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut internal = DocxExtractor::new()
                .extract_content(&data, DOCX_MIME, &config)
                .await
                .unwrap();
            internal.escape_markdown = escape_markdown;
            let content = crate::rendering::render_markdown(&internal);
            let styles = "a <u>u</u> ~~s~~";
            let lines: Vec<_> = content.lines().filter(|line| line.contains("<u>")).collect();
            assert_eq!(
                lines,
                [
                    format!("Head {styles}"),
                    format!("| {styles} |"),
                    styles.to_string(),
                    format!("    {styles}"),
                ],
                "escape {escape_markdown}: {content}"
            );
            assert!(!content.contains(r"\<u\>"), "escape {escape_markdown}: {content}");
            assert!(!content.contains(r"\~\~"), "escape {escape_markdown}: {content}");
        }
    }

    #[tokio::test]
    async fn identical_header_and_footer_variants_are_emitted_once_after_the_body() {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Shared Header")),
            ("word/header2.xml", hf_part("hdr", "Shared Header")),
            ("word/header3.xml", hf_part("hdr", "First Page Header")),
            ("word/footer1.xml", hf_part("ftr", "Shared Footer")),
            ("word/footer2.xml", hf_part("ftr", "Shared Footer")),
        ];
        let files: Vec<(&str, &str)> = parts.iter().map(|(n, c)| (*n, c.as_str())).collect();
        let sect = concat!(
            r#"<w:headerReference w:type="default" r:id="header1"/><w:headerReference w:type="even" r:id="header2"/>"#,
            r#"<w:headerReference w:type="first" r:id="header3"/><w:footerReference w:type="default" r:id="footer1"/>"#,
            r#"<w:footerReference w:type="even" r:id="footer2"/><w:titlePg/>"#,
        );
        let settings = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders/></w:settings>"#;
        let mut files = files;
        files.push(("word/settings.xml", settings));
        let data = build_hf_docx(HF_BODY_XML, sect, &files);
        let config = ExtractionConfig {
            include_document_structure: true,
            content_filter: Some(ContentFilterConfig {
                include_headers: true,
                include_footers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        for format in [OutputFormat::Markdown, OutputFormat::Plain] {
            let internal = DocxExtractor::new()
                .extract_content(&data, DOCX_MIME, &config)
                .await
                .unwrap();
            let result = crate::extraction::derive::derive_extraction_result(internal, true, format.clone());
            let content = result.content.clone();
            assert_eq!(content.matches("Shared Header").count(), 1, "{format:?}: {content}");
            assert_eq!(content.matches("First Page Header").count(), 1, "{format:?}: {content}");
            assert_eq!(content.matches("Shared Footer").count(), 1, "{format:?}: {content}");
            let body = content.find("Body content here.").unwrap();
            for needle in ["Shared Header", "First Page Header", "Shared Footer"] {
                assert!(
                    content.find(needle).unwrap() > body,
                    "{needle} precedes the body: {content}"
                );
            }

            let layers: Vec<_> = result
                .document
                .as_ref()
                .expect("document structure")
                .nodes
                .iter()
                .filter_map(|n| match &n.content {
                    NodeContent::Paragraph { text } => Some((n.content_layer, text.clone())),
                    _ => None,
                })
                .collect();
            let layer_of = |needle: &str| {
                layers
                    .iter()
                    .filter(|(_, text)| text.contains(needle))
                    .map(|(layer, _)| *layer)
                    .collect::<Vec<_>>()
            };
            assert_eq!(layer_of("Shared Header"), vec![crate::types::ContentLayer::Header]);
            assert_eq!(layer_of("First Page Header"), vec![crate::types::ContentLayer::Header]);
            assert_eq!(layer_of("Shared Footer"), vec![crate::types::ContentLayer::Footer]);
        }
    }

    const WML_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

    fn settings_part(flag: &str) -> String {
        format!(r#"<w:settings xmlns:w="{WML_NS}">{flag}</w:settings>"#)
    }

    /// A body with `sections` closed by the given `sectPr` contents: every one but the last
    /// by a paragraph-level `w:sectPr`, the last by the body-level one.
    fn sectioned_body(sections: &[&str]) -> String {
        let mut body = String::new();
        for (i, inner) in sections.iter().enumerate() {
            let sect = format!(r#"<w:sectPr xmlns:r="{REL_NS}">{inner}</w:sectPr>"#);
            if i + 1 == sections.len() {
                body.push_str(&sect);
            } else {
                body.push_str(&format!(
                    "<w:p><w:r><w:t>Section {i} text.</w:t></w:r></w:p><w:p><w:pPr>{sect}</w:pPr></w:p>"
                ));
            }
        }
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{WML_NS}"><w:body>{body}</w:body></w:document>"#
        )
    }

    /// Plain text of the header and footer layers (body excluded) for a document built from
    /// `document_xml` and the extra `files`, with headers and footers included.
    async fn hf_text(document_xml: &str, files: &[(&str, &str)]) -> String {
        hf_text_undeclared(document_xml, files, &[]).await
    }

    /// Like [`hf_text`], but the parts at the `undeclared` paths are in the package without a
    /// relationship naming them.
    async fn hf_text_undeclared(document_xml: &str, files: &[(&str, &str)], undeclared: &[&str]) -> String {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        let hf_files: Vec<(&str, &str)> = files
            .iter()
            .copied()
            .filter(|(path, _)| path.starts_with("word/header") || path.starts_with("word/footer"))
            .filter(|(path, _)| !undeclared.contains(path))
            .collect();
        let rels = hf_rels(&hf_files);
        let mut all = files.to_vec();
        all.push(("word/_rels/document.xml.rels", rels.as_str()));
        let data = build_test_docx_with_files(document_xml, &all);
        let config = ExtractionConfig {
            content_filter: Some(ContentFilterConfig {
                include_headers: true,
                include_footers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let internal = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &config)
            .await
            .unwrap();
        crate::extraction::derive::derive_extraction_result(internal, false, OutputFormat::Plain).content
    }

    fn hf_files<'a>(parts: &'a [(&'a str, String)]) -> Vec<(&'a str, &'a str)> {
        parts.iter().map(|(n, c)| (*n, c.as_str())).collect()
    }

    #[tokio::test]
    async fn a_first_page_part_is_emitted_only_when_the_section_sets_title_pg() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default Header")),
            ("word/header2.xml", hf_part("hdr", "First Header")),
            ("word/footer1.xml", hf_part("ftr", "Default Footer")),
            ("word/footer2.xml", hf_part("ftr", "First Footer")),
        ];
        let refs = concat!(
            r#"<w:headerReference w:type="default" r:id="header1"/><w:headerReference w:type="first" r:id="header2"/>"#,
            r#"<w:footerReference w:type="default" r:id="footer1"/><w:footerReference w:type="first" r:id="footer2"/>"#,
        );
        let without = hf_text(&sectioned_body(&[refs]), &hf_files(&parts)).await;
        assert!(
            without.contains("Default Header") && without.contains("Default Footer"),
            "{without}"
        );
        assert!(
            !without.contains("First Header") && !without.contains("First Footer"),
            "{without}"
        );

        let with_title_pg = format!("{refs}<w:titlePg/>");
        let with = hf_text(&sectioned_body(&[&with_title_pg]), &hf_files(&parts)).await;
        for needle in ["Default Header", "First Header", "Default Footer", "First Footer"] {
            assert_eq!(with.matches(needle).count(), 1, "{needle}: {with}");
        }

        let switched_off = format!(r#"{refs}<w:titlePg w:val="0"/>"#);
        let off = hf_text(&sectioned_body(&[&switched_off]), &hf_files(&parts)).await;
        assert!(!off.contains("First Header"), "{off}");
    }

    #[tokio::test]
    async fn an_even_page_part_is_emitted_only_when_settings_enable_even_and_odd_headers() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default Header")),
            ("word/header2.xml", hf_part("hdr", "Even Header")),
            ("word/footer1.xml", hf_part("ftr", "Default Footer")),
            ("word/footer2.xml", hf_part("ftr", "Even Footer")),
        ];
        let refs = concat!(
            r#"<w:headerReference w:type="default" r:id="header1"/><w:headerReference w:type="even" r:id="header2"/>"#,
            r#"<w:footerReference w:type="default" r:id="footer1"/><w:footerReference w:type="even" r:id="footer2"/>"#,
        );
        let body = sectioned_body(&[refs]);
        let absent = hf_text(&body, &hf_files(&parts)).await;
        assert!(
            !absent.contains("Even Header") && !absent.contains("Even Footer"),
            "{absent}"
        );

        for (flag, emitted) in [
            ("<w:evenAndOddHeaders/>", true),
            (r#"<w:evenAndOddHeaders w:val="1"/>"#, true),
            (r#"<w:evenAndOddHeaders w:val="false"/>"#, false),
        ] {
            let settings = settings_part(flag);
            let mut files = hf_files(&parts);
            files.push(("word/settings.xml", settings.as_str()));
            let text = hf_text(&body, &files).await;
            assert_eq!(text.contains("Even Header"), emitted, "{flag}: {text}");
            assert_eq!(text.contains("Even Footer"), emitted, "{flag}: {text}");
            assert!(text.contains("Default Header"), "{flag}: {text}");
        }
    }

    #[tokio::test]
    async fn a_section_without_its_own_reference_inherits_the_previous_sections_part() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Inherited First Header")),
            ("word/footer1.xml", hf_part("ftr", "Inherited First Footer")),
        ];
        let first =
            r#"<w:headerReference w:type="first" r:id="header1"/><w:footerReference w:type="first" r:id="footer1"/>"#;
        let body = sectioned_body(&[first, "<w:titlePg/>"]);
        let text = hf_text(&body, &hf_files(&parts)).await;
        assert_eq!(text.matches("Inherited First Header").count(), 1, "{text}");
        assert_eq!(text.matches("Inherited First Footer").count(), 1, "{text}");

        let without_inheritor = hf_text(&sectioned_body(&[first]), &hf_files(&parts)).await;
        assert!(
            !without_inheritor.contains("Inherited First Header"),
            "{without_inheritor}"
        );
    }

    #[tokio::test]
    async fn a_previous_section_properties_change_does_not_replace_the_current_part() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Current Header")),
            ("word/header2.xml", hf_part("hdr", "Historical Header")),
        ];
        let sect = r#"<w:headerReference w:type="default" r:id="header1"/><w:sectPrChange w:id="1"><w:sectPr><w:headerReference w:type="default" r:id="header2"/></w:sectPr></w:sectPrChange>"#;
        let text = hf_text(&sectioned_body(&[sect]), &hf_files(&parts)).await;
        assert!(text.contains("Current Header"), "{text}");
        assert!(!text.contains("Historical Header"), "{text}");
    }

    #[tokio::test]
    async fn a_relationship_target_with_dot_segments_still_resolves_its_part() {
        let part = hf_part("hdr", "Dotted Header");
        let rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdDot" Type="{REL_NS}/header" Target="./header1.xml"/></Relationships>"#
        );
        let sect = r#"<w:headerReference w:type="default" r:id="rIdDot"/>"#;
        let data = build_test_docx_with_files(
            &sectioned_body(&[sect]),
            &[("word/header1.xml", &part), ("word/_rels/document.xml.rels", &rels)],
        );
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_headers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let internal = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &config)
            .await
            .unwrap();
        let text = crate::extraction::derive::derive_extraction_result(
            internal,
            false,
            crate::core::config::OutputFormat::Plain,
        )
        .content;
        assert!(text.contains("Dotted Header"), "{text}");
    }

    #[tokio::test]
    async fn a_section_with_its_own_reference_adds_its_part_after_the_earlier_sections() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Chapter One Header")),
            ("word/header2.xml", hf_part("hdr", "Chapter Two Header")),
            ("word/footer1.xml", hf_part("ftr", "Shared Footer")),
        ];
        let first = r#"<w:headerReference w:type="default" r:id="header1"/><w:footerReference w:type="default" r:id="footer1"/>"#;
        let second = r#"<w:headerReference w:type="default" r:id="header2"/>"#;
        let text = hf_text(&sectioned_body(&[first, second]), &hf_files(&parts)).await;
        let one = text.find("Chapter One Header").expect(&text);
        let two = text.find("Chapter Two Header").expect(&text);
        assert!(one < two, "{text}");
        assert_eq!(text.matches("Shared Footer").count(), 1, "{text}");
    }

    #[tokio::test]
    async fn even_and_default_parts_carry_across_sections_and_a_later_section_adds_its_own() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default One")),
            ("word/header2.xml", hf_part("hdr", "Even One")),
            ("word/header3.xml", hf_part("hdr", "Default Three")),
        ];
        let settings = settings_part("<w:evenAndOddHeaders/>");
        let first =
            r#"<w:headerReference w:type="default" r:id="header1"/><w:headerReference w:type="even" r:id="header2"/>"#;
        let third = r#"<w:headerReference w:type="default" r:id="header3"/>"#;
        let mut files = hf_files(&parts);
        files.push(("word/settings.xml", settings.as_str()));
        let text = hf_text(&sectioned_body(&[first, "", third]), &files).await;
        for needle in ["Default One", "Even One", "Default Three"] {
            assert_eq!(text.matches(needle).count(), 1, "{needle}: {text}");
        }
        assert!(
            text.find("Default One").unwrap() < text.find("Default Three").unwrap(),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_document_without_any_sect_pr_emits_no_headers_or_footers() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Unshown Header")),
            ("word/footer1.xml", hf_part("ftr", "Unshown Footer")),
        ];
        let text = hf_text(HF_BODY_XML, &hf_files(&parts)).await;
        assert!(text.contains("Body content here."), "{text}");
        assert!(!text.contains("Unshown"), "{text}");
    }

    #[tokio::test]
    async fn a_strict_namespace_settings_part_enables_even_and_odd_headers() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default Header")),
            ("word/header2.xml", hf_part("hdr", "Even Header")),
        ];
        let settings = r#"<s:settings xmlns:s="http://purl.oclc.org/ooxml/wordprocessingml/main"><s:evenAndOddHeaders/></s:settings>"#;
        let sect =
            r#"<w:headerReference w:type="default" r:id="header1"/><w:headerReference w:type="even" r:id="header2"/>"#;
        let mut files = hf_files(&parts);
        files.push(("word/settings.xml", settings));
        let text = hf_text(&sectioned_body(&[sect]), &files).await;
        assert!(text.contains("Even Header"), "{text}");
        let without_settings = hf_text(&sectioned_body(&[sect]), &hf_files(&parts)).await;
        assert!(!without_settings.contains("Even Header"), "{without_settings}");
    }

    #[tokio::test]
    async fn a_section_break_inside_a_paragraph_property_change_activates_nothing() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Current Header")),
            ("word/header2.xml", hf_part("hdr", "Historical Header")),
        ];
        let historical = format!(
            r#"<w:p><w:pPr><w:pPrChange w:id="1"><w:pPr><w:sectPr xmlns:r="{REL_NS}"><w:headerReference w:type="default" r:id="header2"/></w:sectPr></w:pPr></w:pPrChange></w:pPr><w:r><w:t>Edited paragraph.</w:t></w:r></w:p>"#
        );
        let sect = r#"<w:headerReference w:type="default" r:id="header1"/>"#;
        let document = sectioned_body(&[sect]).replace("<w:body>", &format!("<w:body>{historical}"));
        let text = hf_text(&document, &hf_files(&parts)).await;
        assert!(text.contains("Current Header"), "{text}");
        assert!(!text.contains("Historical Header"), "{text}");
    }

    #[tokio::test]
    async fn escaped_relationship_ids_and_a_relationship_named_settings_part_still_apply() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default Header")),
            ("word/header2.xml", hf_part("hdr", "Even Header")),
            ("word/settings1.xml", settings_part("<w:evenAndOddHeaders/>")),
        ];
        let rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId&#49;" Type="{REL_NS}/header" Target="header1.xml"/><Relationship Id="rId2" Type="{REL_NS}/header" Target="header2.xml"/><Relationship Id="rId3" Type="{REL_NS}/settings" Target="settings1.xml"/></Relationships>"#
        );
        let sect =
            r#"<w:headerReference w:type="default" r:id="rId1"/><w:headerReference w:type="even" r:id="rId&#50;"/>"#;
        let mut files = hf_files(&parts);
        files.push(("word/_rels/document.xml.rels", rels.as_str()));
        let data = build_test_docx_with_files(&sectioned_body(&[sect]), &files);
        let config = ExtractionConfig {
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_headers: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let internal = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &config)
            .await
            .unwrap();
        let text = crate::extraction::derive::derive_extraction_result(
            internal,
            false,
            crate::core::config::OutputFormat::Plain,
        )
        .content;
        assert!(
            text.contains("Default Header") && text.contains("Even Header"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_malformed_inactive_first_page_part_does_not_fail_the_extraction() {
        let malformed = format!(r#"<w:hdr xmlns:w="{WML_NS}"><w:p><w:r><w:t>Broken</w:r></w:p>"#);
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default Header")),
            ("word/header2.xml", malformed),
        ];
        let sect =
            r#"<w:headerReference w:type="default" r:id="header1"/><w:headerReference w:type="first" r:id="header2"/>"#;
        let text = hf_text(&sectioned_body(&[sect]), &hf_files(&parts)).await;
        assert!(text.contains("Default Header"), "{text}");
        assert!(!text.contains("Broken"), "{text}");
    }

    #[tokio::test]
    async fn header_and_footer_parts_no_section_references_are_not_emitted() {
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Referenced Header")),
            ("word/header2.xml", hf_part("hdr", "Declared But Unreferenced Header")),
            ("word/header9.xml", hf_part("hdr", "Orphan Header")),
            ("word/header10.xml", hf_part("hdr", "Undeclared Header")),
            ("word/footer1.xml", hf_part("ftr", "Declared But Unreferenced Footer")),
        ];
        let sect = r#"<w:headerReference w:type="default" r:id="header1"/>"#;
        let text = hf_text_undeclared(
            &sectioned_body(&[sect]),
            &hf_files(&parts),
            &["word/header9.xml", "word/header10.xml"],
        )
        .await;
        assert!(text.contains("Referenced Header"), "{text}");
        for absent in [
            "Declared But Unreferenced Header",
            "Orphan Header",
            "Undeclared Header",
            "Declared But Unreferenced Footer",
        ] {
            assert!(!text.contains(absent), "{absent} was emitted: {text}");
        }
    }

    #[tokio::test]
    async fn alias_and_strict_namespace_prefixes_still_resolve_the_active_parts() {
        const STRICT_WML: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";
        const STRICT_REL: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";
        let parts = [
            ("word/header1.xml", hf_part("hdr", "Default Header")),
            ("word/header2.xml", hf_part("hdr", "First Header")),
        ];
        let settings = format!(r#"<x:settings xmlns:x="{WML_NS}"><x:evenAndOddHeaders/></x:settings>"#);
        for (wml, rel) in [(WML_NS, REL_NS), (STRICT_WML, STRICT_REL)] {
            let document = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><x:document xmlns:x="{wml}" xmlns:rel="{rel}"><x:body><x:sectPr><x:headerReference x:type="default" rel:id="header1"/><x:headerReference x:type="first" rel:id="header2"/><x:titlePg/></x:sectPr></x:body></x:document>"#
            );
            let mut files = hf_files(&parts);
            files.push(("word/settings.xml", settings.as_str()));
            let text = hf_text(&document, &files).await;
            assert!(text.contains("Default Header"), "{wml}: {text}");
            assert!(text.contains("First Header"), "{wml}: {text}");
        }
    }

    #[tokio::test]
    async fn a_dropped_header_table_is_removed_from_the_tables() {
        let header = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:tbl><w:tr><w:tc><w:p><w:r><w:t>HeaderCell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
  <w:p/>
</w:hdr>"#;
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:tbl><w:tr><w:tc><w:p><w:r><w:t>BodyCell</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body>
</w:document>"#;
        let data = build_hf_docx(body, DEFAULT_HF_SECT, &[("word/header1.xml", header)]);
        for (include, expected_tables) in [(false, 1), (true, 2)] {
            let config = ExtractionConfig {
                content_filter: Some(crate::core::config::ContentFilterConfig {
                    include_headers: include,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let internal = DocxExtractor::new()
                .extract_content(&data, DOCX_MIME, &config)
                .await
                .unwrap();
            assert_eq!(internal.tables.len(), expected_tables, "include_headers={include}");
            let referenced: Vec<u32> = internal
                .elements
                .iter()
                .filter_map(|e| match e.kind {
                    crate::types::internal::ElementKind::Table { table_index } => Some(table_index),
                    _ => None,
                })
                .collect();
            assert_eq!(referenced.len(), expected_tables);
            assert!(referenced.iter().all(|i| (*i as usize) < internal.tables.len()));
            assert!(format!("{:?}", internal.tables[referenced[0] as usize]).contains("BodyCell"));
        }
    }

    #[tokio::test]
    async fn test_full_extraction_with_footnotes() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>Text with note</w:t></w:r>
      <w:r><w:footnoteReference w:id="2"/></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="0" w:type="separator"><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="1" w:type="continuationSeparator"><w:p><w:r><w:t>continuation</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2"><w:p><w:r><w:t>This is the footnote content.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;

        let data = build_test_docx_with_parts(document_xml, None, Some(footnotes_xml), None, None, None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("[^1]"),
            "Should have footnote ref: {}",
            result.content
        );
        let doc = result.document.as_ref().expect("should have document structure");
        let has_footnote = doc.nodes.iter().any(
            |n| matches!(&n.content, crate::types::NodeContent::Footnote { text } if text.contains("footnote content")),
        );
        assert!(has_footnote, "DocumentStructure should contain footnote node");
        assert!(!result.content.contains("separator"), "Separator should be filtered");
        assert!(
            !result.content.contains("continuation"),
            "Continuation should be filtered"
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        assert!(
            !doc.relationships.is_empty(),
            "Should have footnote relationships in DocumentStructure"
        );
    }

    #[tokio::test]
    async fn plain_table_cell_carries_no_footnote_marker() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Cell with note</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1"><w:p><w:r><w:t>The footnote.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
        let data = build_test_docx_with_parts(document_xml, None, Some(footnotes_xml), None, None, None, None);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        let cell_line = plain
            .lines()
            .find(|line| line.contains("Cell with note"))
            .unwrap_or_else(|| panic!("the cell text is document text: {plain}"));
        assert!(
            !cell_line.contains("[^"),
            "a Plain table cell carries no note marker: {plain}"
        );
    }

    #[tokio::test]
    async fn footnote_in_a_tracked_deleted_row_is_dropped_and_does_not_shift_numbering() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="9" w:author="A"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Removed cell</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Kept cell</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>After table</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1"><w:p><w:r><w:t>Removed note text.</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2"><w:p><w:r><w:t>Kept note text.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
        let data = build_test_docx_with_parts(document_xml, None, Some(footnotes_xml), None, None, None, None);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(!plain.contains("Removed"), "deleted row and its note are gone: {plain}");
        assert!(plain.contains("Kept cell"), "{plain}");
        assert!(plain.contains("After table[^1]"), "later note is numbered 1: {plain}");
        assert!(plain.contains("Kept note text."), "{plain}");
        assert!(!plain.contains("[^2]"), "numbering did not skip: {plain}");
    }

    #[tokio::test]
    async fn footnote_in_a_tracked_deleted_cell_is_dropped_and_does_not_shift_numbering() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc><w:tcPr><w:cellDel w:id="9" w:author="A"/></w:tcPr><w:p><w:r><w:t>Removed cell</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Kept cell</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>After table</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1"><w:p><w:r><w:t>Removed note text.</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2"><w:p><w:r><w:t>Kept note text.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
        let data = build_test_docx_with_parts(document_xml, None, Some(footnotes_xml), None, None, None, None);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(
            !plain.contains("Removed"),
            "deleted cell and its note are gone: {plain}"
        );
        assert!(plain.contains("Kept cell"), "{plain}");
        assert!(plain.contains("After table[^1]"), "later note is numbered 1: {plain}");
        assert!(plain.contains("Kept note text."), "{plain}");
        assert!(!plain.contains("[^2]"), "numbering did not skip: {plain}");
    }

    #[tokio::test]
    async fn comment_only_referenced_in_a_tracked_deleted_cell_is_dropped() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:tc><w:tcPr><w:cellDel w:id="9" w:author="A"/></w:tcPr><w:p><w:r><w:t>Removed cell</w:t></w:r><w:r><w:commentReference w:id="0"/></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Kept cell</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>Live text</w:t></w:r><w:r><w:commentReference w:id="1"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0" w:author="A"><w:p><w:r><w:t>Removed comment text.</w:t></w:r></w:p></w:comment>
  <w:comment w:id="1" w:author="A"><w:p><w:r><w:t>Live comment text.</w:t></w:r></w:p></w:comment>
</w:comments>"#;
        let data = build_test_docx_with_files(document_xml, &[("word/comments.xml", comments_xml)]);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(!plain.contains("Removed"), "{plain}");
        assert!(plain.contains("Kept cell"), "{plain}");
        assert!(plain.contains("Live comment text."), "{plain}");
    }

    #[tokio::test]
    async fn comment_only_referenced_in_a_tracked_deleted_row_is_dropped() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr>
        <w:trPr><w:del w:id="9" w:author="A"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Removed cell</w:t></w:r><w:r><w:commentReference w:id="0"/></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>Live text</w:t></w:r><w:r><w:commentReference w:id="1"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0" w:author="A"><w:p><w:r><w:t>Removed comment text.</w:t></w:r></w:p></w:comment>
  <w:comment w:id="1" w:author="A"><w:p><w:r><w:t>Live comment text.</w:t></w:r></w:p></w:comment>
</w:comments>"#;
        let data = build_test_docx_with_files(document_xml, &[("word/comments.xml", comments_xml)]);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(!plain.contains("Removed"), "{plain}");
        assert!(plain.contains("Live comment text."), "{plain}");
    }

    /// The text of a deletion is in `w:delText`, but what else it holds looks like live content.
    #[tokio::test]
    async fn a_tracked_deletion_takes_its_tabs_symbols_boxes_and_equations_with_it() {
        const TEXT_BOX: &str = r#"<w:txbxContent><w:p><w:r><w:t>BOX</w:t></w:r></w:p></w:txbxContent>"#;
        let deleted = [
            r#"<w:r><w:delText>gone</w:delText><w:tab/><w:br/><w:cr/><w:noBreakHyphen/></w:r>"#.to_string(),
            r#"<w:r><w:sym w:font="Wingdings" w:char="F0E0"/></w:r>"#.to_string(),
            r#"<m:oMath><m:r><m:t>x=1</m:t></m:r></m:oMath>"#.to_string(),
            r#"<m:oMathPara><m:oMath><m:r><m:t>y=2</m:t></m:r></m:oMath></m:oMathPara>"#.to_string(),
            format!(r#"<w:r><w:pict><v:shape><v:textbox>{TEXT_BOX}</v:textbox></v:shape></w:pict></w:r>"#),
            format!(r#"<w:r><w:drawing><wps:wsp><wps:txbx>{TEXT_BOX}</wps:txbx></wps:wsp></w:drawing></w:r>"#),
        ];
        for deleted in deleted {
            let document_xml = format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body><w:p><w:r><w:t>Kept</w:t></w:r><w:del w:id="1" w:author="A">{deleted}</w:del><w:r><w:t>text</w:t></w:r></w:p></w:body></w:document>"#
            );
            let internal = DocxExtractor::new()
                .extract_content(&build_test_docx(&document_xml), DOCX_MIME, &ExtractionConfig::default())
                .await
                .unwrap();
            assert_eq!(
                crate::rendering::render_plain(&internal).trim(),
                "Kepttext",
                "{deleted}"
            );
        }
    }

    #[tokio::test]
    async fn a_note_or_comment_referenced_only_from_a_tracked_deletion_is_dropped() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>First</w:t></w:r><w:del w:id="9" w:author="A"><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:commentReference w:id="0"/></w:r></w:del></w:p>
    <w:p><w:r><w:t>Second</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
    <w:p><w:r><w:t>Third</w:t></w:r><w:r><w:commentReference w:id="1"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1"><w:p><w:r><w:t>Removed note text.</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2"><w:p><w:r><w:t>Kept note text.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
        let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0" w:author="A"><w:p><w:r><w:t>Removed comment text.</w:t></w:r></w:p></w:comment>
  <w:comment w:id="1" w:author="A"><w:p><w:r><w:t>Kept comment text.</w:t></w:r></w:p></w:comment>
</w:comments>"#;
        let data = build_test_docx_with_files(
            document_xml,
            &[
                ("word/footnotes.xml", footnotes_xml),
                ("word/comments.xml", comments_xml),
            ],
        );
        let internal = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &ExtractionConfig::default())
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(!plain.contains("Removed"), "{plain}");
        assert!(plain.contains("Second[^1]"), "later note is numbered 1: {plain}");
        assert!(plain.contains("Kept note text."), "{plain}");
        assert!(plain.contains("Kept comment text."), "{plain}");
    }

    /// Headers, footers and notes count for what a deletion takes with it, both ways: a comment
    /// deleted there goes, and one that is still referenced there stays.
    #[tokio::test]
    async fn deletions_in_headers_and_notes_take_their_comments_with_them() {
        const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        let comment_mark = |id: u32| format!(r#"<w:r><w:commentReference w:id="{id}"/></w:r>"#);
        let note_mark = |id: u32| format!(r#"<w:r><w:footnoteReference w:id="{id}"/></w:r>"#);
        let deleted = |runs: &str| format!(r#"<w:del w:id="9" w:author="A">{runs}</w:del>"#);

        let document_xml = with_default_hf_sect(&format!(
            r#"<w:document {NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r>{}{}{}</w:p></w:body></w:document>"#,
            note_mark(2),
            deleted(&note_mark(1)),
            deleted(&comment_mark(1)),
        ));
        // Comment 0 is deleted in the header and comment 1 only in the body.
        let header_xml = format!(
            r#"<w:hdr {NS}><w:p><w:r><w:t>Head</w:t></w:r>{}{}</w:p></w:hdr>"#,
            deleted(&comment_mark(0)),
            comment_mark(1),
        );
        // Note 1 goes with its reference and takes comment 2 along. Note 2 stays and deletes comment 3.
        let footnotes_xml = format!(
            r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p><w:r><w:t>Removed note</w:t></w:r>{}</w:p></w:footnote><w:footnote w:id="2"><w:p><w:r><w:t>Kept note</w:t></w:r>{}{}</w:p></w:footnote></w:footnotes>"#,
            comment_mark(2),
            deleted(&comment_mark(3)),
            comment_mark(4),
        );
        let comments: String = ["Removed", "Kept", "Removed", "Removed", "Kept"]
            .iter()
            .enumerate()
            .map(|(id, text)| {
                format!(r#"<w:comment w:id="{id}" w:author="A"><w:p><w:r><w:t>{text} comment {id}</w:t></w:r></w:p></w:comment>"#)
            })
            .collect();
        let comments_xml = format!("<w:comments {NS}>{comments}</w:comments>");
        let rels = hf_rels(&[("word/header1.xml", ""), ("word/footer1.xml", "")]);
        let data = build_test_docx_with_files(
            &document_xml,
            &[
                ("word/header1.xml", &header_xml),
                ("word/footer1.xml", &format!("<w:ftr {NS}><w:p/></w:ftr>")),
                ("word/footnotes.xml", &footnotes_xml),
                ("word/comments.xml", &comments_xml),
                ("word/_rels/document.xml.rels", &rels),
            ],
        );
        let internal = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &ExtractionConfig::default())
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(!plain.contains("Removed"), "{plain}");
        for kept in ["Kept note", "Kept comment 1", "Kept comment 4"] {
            assert!(plain.contains(kept), "{kept}: {plain}");
        }
    }

    /// A note can refer to one that is defined before or after it, also across the footnotes and
    /// endnotes. What a deletion takes with it is the same in every order.
    #[tokio::test]
    async fn the_order_of_the_notes_does_not_decide_which_ones_a_deletion_takes() {
        let mark = |kind: &str, id: u32| format!(r#"<w:r><w:{kind}Reference w:id="{id}"/></w:r>"#);
        let deleted = |runs: &str| format!(r#"<w:del w:id="9" w:author="A">{runs}</w:del>"#);
        for (target, other) in [
            ("footnote", "footnote"),
            ("footnote", "endnote"),
            ("endnote", "footnote"),
            ("endnote", "endnote"),
        ] {
            for (is_first, is_kept) in [(true, true), (true, false), (false, true), (false, false)] {
                // The body deletes its reference to the target and the other note still has one, or
                // the only reference to the target is deleted in the other note.
                let (in_body, in_other) = if is_kept {
                    (deleted(&mark(target, 1)), mark(target, 1))
                } else {
                    (String::new(), deleted(&mark(target, 1)))
                };
                let document = format!(
                    r#"<w:document {PART_NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r>{}{in_body}</w:p></w:body></w:document>"#,
                    mark(other, 2)
                );
                let mut notes = [
                    (
                        target,
                        format!(
                            r#"<w:{target} w:id="1"><w:p><w:r><w:t>Target note</w:t></w:r></w:p>{}</w:{target}>"#,
                            picture_paragraph("rId1", "chart")
                        ),
                    ),
                    (
                        other,
                        format!(
                            r#"<w:{other} w:id="2"><w:p><w:r><w:t>Other note</w:t></w:r>{in_other}</w:p></w:{other}>"#
                        ),
                    ),
                ];
                if !is_first {
                    notes.reverse();
                }
                let part = |kind: &str| {
                    let notes: String = notes
                        .iter()
                        .filter(|(note_kind, _)| *note_kind == kind)
                        .map(|(_, note)| note.as_str())
                        .collect();
                    format!("<w:{kind}s {PART_NS}>{notes}</w:{kind}s>")
                };
                let data = docx_package(&[
                    ("word/document.xml", &document),
                    ("word/footnotes.xml", &part("footnote")),
                    ("word/endnotes.xml", &part("endnote")),
                    (
                        &format!("word/_rels/{target}s.xml.rels"),
                        &rels_part(&[("rId1", "image", "media/chart.png")]),
                    ),
                    ("word/media/chart.png", "chart bytes"),
                ]);

                let extracted = extract_with_images(&data).await;

                let case = format!("{target} in {other}, first: {is_first}, kept: {is_kept}");
                let plain = crate::rendering::render_plain(&extracted);
                assert_eq!(plain.contains("Target note"), is_kept, "{case}: {plain}");
                assert!(plain.contains("Other note"), "{case}: {plain}");
                assert_eq!(extracted.images.len(), usize::from(is_kept), "{case}");
            }
        }
    }

    #[tokio::test]
    async fn text_boxes_keep_their_order_and_visibility_in_docx_stories() {
        use crate::core::config::{ContentFilterConfig, OutputFormat};
        use crate::types::{ContentLayer, NodeContent};

        const SELECTED_BOX: &str = "SelectedHeaderFallbackBox";

        let namespaces = format!(
            r#"{PART_NS} xmlns:v="urn:schemas-microsoft-com:vml" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:x="urn:xberg:test:unsupported-drawing""#
        );
        let vml = |label: &str| {
            format!(
                "<w:pict><v:shape><v:textbox><w:txbxContent><w:p><w:r><w:t>{label}</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape></w:pict>"
            )
        };
        let draw = |label: &str| {
            format!(
                r#"<w:drawing><wp:inline><wp:extent cx="914400" cy="457200"/><wp:docPr id="1" name="Text box"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:cNvSpPr txBox="1"/><wps:spPr/><wps:txbx><w:txbxContent><w:p><w:r><w:t>{label}</w:t></w:r></w:p></w:txbxContent></wps:txbx><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing>"#
            )
        };
        let story = |part: &str, textbox: &str| {
            format!(
                r#"<w:p><w:r><w:t>{part}Start</w:t>{textbox}<w:t>{part}End</w:t></w:r><w:r><mc:AlternateContent><mc:Choice Requires="wps"><w:t>{part}Choice</w:t></mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent></w:r><w:r><w:rPr><w:vanish/></w:rPr>{}</w:r></w:p>"#,
                vml("UnusedFallbackBox"),
                draw("HiddenStoryBox")
            )
        };
        let doc = format!(
            r#"<w:document {namespaces}><w:body><w:p><w:r><w:t>Body anchor</w:t><w:footnoteReference w:id="2"/><w:endnoteReference w:id="2"/><w:commentReference w:id="7"/></w:r></w:p></w:body></w:document>"#
        );
        let header_boxes = format!(
            r#"{}<mc:AlternateContent><mc:Choice Requires="x"><x:shape/></mc:Choice><mc:Fallback>{}</mc:Fallback></mc:AlternateContent>"#,
            vml("HeaderBox"),
            vml(SELECTED_BOX)
        );
        let header = format!(r#"<w:hdr {namespaces}>{}</w:hdr>"#, story("Header", &header_boxes));
        let footer = format!(r#"<w:ftr {namespaces}>{}</w:ftr>"#, story("Footer", &draw("FooterBox")));
        let footnotes = format!(
            r#"<w:footnotes {namespaces}><w:footnote w:id="2">{}</w:footnote></w:footnotes>"#,
            story("Footnote", &vml("FootnoteBox"))
        );
        let endnotes = format!(
            r#"<w:endnotes {namespaces}><w:endnote w:id="2">{}</w:endnote></w:endnotes>"#,
            story("Endnote", &draw("EndnoteBox"))
        );
        let comments = format!(
            r#"<w:comments {namespaces}><w:comment w:id="7" w:author="Reviewer">{}</w:comment></w:comments>"#,
            story("Comment", &vml("CommentBox"))
        );
        let data = build_hf_docx(
            &doc,
            DEFAULT_HF_SECT,
            &[
                ("word/header1.xml", &header),
                ("word/footer1.xml", &footer),
                ("word/footnotes.xml", &footnotes),
                ("word/endnotes.xml", &endnotes),
                ("word/comments.xml", &comments),
            ],
        );
        for enabled in [true, false] {
            let config = ExtractionConfig {
                include_document_structure: true,
                content_filter: Some(ContentFilterConfig {
                    include_headers: enabled,
                    include_footers: enabled,
                    include_comments: enabled,
                    include_hidden_text: false,
                    ..Default::default()
                }),
                ..Default::default()
            };
            for format in [OutputFormat::Plain, OutputFormat::Markdown] {
                let internal = DocxExtractor::new()
                    .extract_content(&data, DOCX_MIME, &config)
                    .await
                    .unwrap();
                let result = crate::extraction::derive::derive_extraction_result(internal, true, format);
                let content = &result.content;
                let selected_nodes: Vec<_> = result
                    .document
                    .as_ref()
                    .expect("document structure")
                    .nodes
                    .iter()
                    .filter(
                        |node| matches!(&node.content, NodeContent::Paragraph { text } if text.contains(SELECTED_BOX)),
                    )
                    .collect();
                assert_eq!(content.matches(SELECTED_BOX).count(), usize::from(enabled));
                assert_eq!(selected_nodes.len(), usize::from(enabled));
                if enabled {
                    assert!(content.find("HeaderBox").unwrap() < content.find(SELECTED_BOX).unwrap());
                    assert!(content.find(SELECTED_BOX).unwrap() < content.find("HeaderEnd").unwrap());
                    assert_eq!(selected_nodes[0].content_layer, ContentLayer::Header);
                    assert!(matches!(
                        &selected_nodes[0].content,
                        NodeContent::Paragraph { text } if text.contains("HeaderStart") && text.contains("HeaderEnd")
                    ));
                }
                for (part, expected) in [
                    ("Header", enabled),
                    ("Footer", enabled),
                    ("Footnote", true),
                    ("Endnote", true),
                    ("Comment", enabled),
                ] {
                    let labels = ["Start", "Box", "End", "Choice"].map(|suffix| format!("{part}{suffix}"));
                    if expected {
                        let positions = labels.map(|label| {
                            assert_eq!(content.matches(label.as_str()).count(), 1, "{label}: {content}");
                            content.find(label.as_str()).unwrap()
                        });
                        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{content}");
                    } else {
                        assert!(
                            labels.iter().all(|label| !content.contains(label.as_str())),
                            "{content}"
                        );
                    }
                }
                assert!(!content.contains("UnusedFallbackBox"), "{content}");
                assert!(!content.contains("HiddenStoryBox"), "{content}");
            }
        }
    }

    /// The text of a text box does not show its references, but they count as well.
    #[tokio::test]
    async fn a_comment_that_a_text_box_still_refers_to_stays() {
        const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape""#;
        let mark = r#"<w:r><w:commentReference w:id="7"/></w:r>"#;
        let deleted = |runs: &str| format!(r#"<w:del w:id="9" w:author="A">{runs}</w:del>"#);
        let text_box = |runs: &str| {
            let content = format!(r#"<w:txbxContent><w:p><w:r><w:t>Box</w:t></w:r>{runs}</w:p></w:txbxContent>"#);
            [
                format!(r#"<w:r><w:pict><v:shape><v:textbox>{content}</v:textbox></v:shape></w:pict></w:r>"#),
                format!(r#"<w:r><w:drawing><wps:wsp><wps:txbx>{content}</wps:txbx></wps:wsp></w:drawing></w:r>"#),
            ]
        };
        let comments = format!(
            r#"<w:comments {NS}><w:comment w:id="7" w:author="A"><w:p><w:r><w:t>Remark</w:t></w:r></w:p></w:comment></w:comments>"#
        );
        for form in 0..2 {
            for (runs, is_kept) in [
                (format!("{}{}", deleted(mark), text_box(mark)[form]), true),
                (format!("{}{}", deleted(mark), text_box("")[form]), false),
                (text_box(&deleted(mark))[form].clone(), false),
                (deleted(&text_box(mark)[form]), false),
                (text_box(mark)[form].clone(), true),
            ] {
                let document = format!(
                    r#"<w:document {NS}><w:body><w:p><w:r><w:t>Body</w:t></w:r>{runs}</w:p></w:body></w:document>"#
                );
                let data = build_test_docx_with_files(&document, &[("word/comments.xml", &comments)]);
                let internal = DocxExtractor::new()
                    .extract_content(&data, DOCX_MIME, &ExtractionConfig::default())
                    .await
                    .unwrap();
                let plain = crate::rendering::render_plain(&internal);
                assert_eq!(plain.contains("Remark"), is_kept, "{runs}: {plain}");
            }
        }
    }

    /// A paragraph that deletes its reference to note 7 and comment 7.
    const DELETED_MARKS: &str = r#"<w:p><w:del w:id="9" w:author="A"><w:r><w:footnoteReference w:id="7"/><w:commentReference w:id="7"/></w:r></w:del></w:p>"#;

    /// Whether note 7 and comment 7 stay next to what refers to them: `body`, the last runs of the
    /// note itself and `other_notes`.
    async fn note_and_comment_7_stay(body: &str, in_note: &str, other_notes: &str) -> (bool, bool) {
        let document = format!(
            r#"<w:document {PART_NS} xmlns:v="urn:schemas-microsoft-com:vml" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body><w:p><w:r><w:t>Body</w:t></w:r></w:p>{body}</w:body></w:document>"#
        );
        let footnotes = format!(
            r#"<w:footnotes {PART_NS}>{other_notes}<w:footnote w:id="7"><w:p><w:r><w:t>The note</w:t></w:r>{in_note}</w:p>{}</w:footnote></w:footnotes>"#,
            picture_paragraph("rId1", "chart")
        );
        let comments = format!(
            r#"<w:comments {PART_NS}><w:comment w:id="7" w:author="A"><w:p><w:r><w:t>The comment</w:t></w:r></w:p></w:comment></w:comments>"#
        );
        let data = docx_package(&[
            ("word/document.xml", &document),
            ("word/footnotes.xml", &footnotes),
            ("word/comments.xml", &comments),
            (
                "word/_rels/footnotes.xml.rels",
                &rels_part(&[("rId1", "image", "media/chart.png")]),
            ),
            ("word/media/chart.png", "chart bytes"),
        ]);
        let config = ExtractionConfig {
            images: Some(crate::core::config::extraction::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            content_filter: Some(crate::core::config::ContentFilterConfig {
                include_hidden_text: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        let extracted = DocxExtractor::new()
            .extract_content(&data, DOCX_MIME, &config)
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&extracted);
        let has_note = plain.contains("The note");
        let has_picture = extracted
            .images
            .iter()
            .any(|image| image.source_path.as_deref() == Some("media/chart.png"));
        assert_eq!(has_picture, has_note, "{body}: {plain}");
        (has_note, plain.contains("The comment"))
    }

    /// A reference counts by where it stands, and both XML forms of it are the same.
    #[tokio::test]
    async fn only_a_reference_in_kept_content_keeps_what_a_deletion_refers_to() {
        const VANISH: &str = "<w:rPr><w:vanish/></w:rPr>";
        for marks in [
            r#"<w:footnoteReference w:id="7"/><w:commentReference w:id="7"/>"#,
            r#"<w:footnoteReference w:id="7"></w:footnoteReference><w:commentReference w:id="7"></w:commentReference>"#,
            r#"<w:footnoteReference w:id="&#55;"/><w:commentReference w:id="&#x37;"/>"#,
        ] {
            let moved =
                |content: &str| format!(r#"<w:p><w:moveFrom w:id="8" w:author="A">{content}</w:moveFrom></w:p>"#);
            let mut cases = vec![
                (format!("<w:p><w:r>{marks}</w:r></w:p>"), true),
                (format!("<w:p><w:r>{VANISH}{marks}</w:r></w:p>"), false),
                (moved(&format!("<w:r>{marks}</w:r>")), false),
                (
                    format!(r#"<w:p><w:del w:id="8" w:author="A"><w:r>{marks}</w:r></w:del></w:p>"#),
                    false,
                ),
            ];
            for run_properties in ["", VANISH] {
                let content = format!(
                    "<w:txbxContent><w:p><w:r><w:t>Box</w:t></w:r><w:r>{run_properties}{marks}</w:r></w:p></w:txbxContent>"
                );
                for text_box in [
                    format!("<w:pict><v:shape><v:textbox>{content}</v:textbox></v:shape></w:pict>"),
                    format!("<w:drawing><wps:wsp><wps:txbx>{content}</wps:txbx></wps:wsp></w:drawing>"),
                ] {
                    let is_shown = run_properties.is_empty();
                    cases.push((format!("<w:p><w:r>{text_box}</w:r></w:p>"), is_shown));
                    cases.push((format!("<w:p><w:r>{VANISH}{text_box}</w:r></w:p>"), false));
                    cases.push((moved(&format!("<w:r>{text_box}</w:r>")), false));
                }
            }
            for (other, is_kept) in cases {
                let stays = note_and_comment_7_stay(&format!("{DELETED_MARKS}{other}"), "", "").await;
                assert_eq!(stays, (is_kept, is_kept), "{other}");
            }
        }
    }

    /// A hidden reference counts for nothing, but a deletion around it takes the note and the comment
    /// with it, also when the reference is in a text box.
    #[tokio::test]
    async fn a_deletion_takes_what_a_hidden_reference_in_it_refers_to() {
        let hidden =
            r#"<w:r><w:rPr><w:vanish/></w:rPr><w:footnoteReference w:id="7"/><w:commentReference w:id="7"/></w:r>"#;
        let content = format!("<w:txbxContent><w:p><w:r><w:t>Box</w:t></w:r>{hidden}</w:p></w:txbxContent>");
        for runs in [
            hidden.to_string(),
            format!("<w:r><w:pict><v:shape><v:textbox>{content}</v:textbox></v:shape></w:pict></w:r>"),
            format!("<w:r><w:drawing><wps:wsp><wps:txbx>{content}</wps:txbx></wps:wsp></w:drawing></w:r>"),
        ] {
            let deleted = format!(r#"<w:p><w:del w:id="8" w:author="A">{runs}</w:del></w:p>"#);
            assert_eq!(
                note_and_comment_7_stay(&deleted, "", "").await,
                (false, false),
                "{runs}"
            );
            let not_deleted = format!("<w:p>{runs}</w:p>");
            assert_eq!(
                note_and_comment_7_stay(&not_deleted, "", "").await,
                (true, true),
                "{runs}"
            );
        }
    }

    /// A text box in a field instruction is not shown, but the deletions in it are deletions as well.
    #[tokio::test]
    async fn a_deletion_in_a_field_instruction_takes_what_it_refers_to() {
        let content = format!("<w:txbxContent>{DELETED_MARKS}</w:txbxContent>");
        for text_box in [
            format!("<w:pict><v:shape><v:textbox>{content}</v:textbox></v:shape></w:pict>"),
            format!("<w:drawing><wps:wsp><wps:txbx>{content}</wps:txbx></wps:wsp></w:drawing>"),
        ] {
            let body = format!(
                r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/>{text_box}<w:fldChar w:fldCharType="separate"/><w:t>high</w:t><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
            );
            assert_eq!(
                note_and_comment_7_stay(&body, "", "").await,
                (false, false),
                "{text_box}"
            );
        }
    }

    /// The deletion of a row or cell is marked in its properties, also in the table of a text box.
    #[tokio::test]
    async fn a_deleted_row_or_cell_of_a_text_box_takes_its_references_with_it() {
        let marks = r#"<w:r><w:footnoteReference w:id="7"/><w:commentReference w:id="7"/></w:r>"#;
        for (row_mark, cell_mark, is_kept) in [
            (r#"<w:del w:id="8" w:author="A"/>"#, "", false),
            (r#"<w:del w:id="8" w:author="A"></w:del>"#, "", false),
            ("", r#"<w:cellDel w:id="8" w:author="A"/>"#, false),
            ("<w:cantSplit/>", "<w:noWrap/>", true),
            // The old properties of a tracked change delete nothing.
            (
                r#"<w:trPrChange w:id="8" w:author="A"><w:trPr><w:del w:id="9" w:author="A"/></w:trPr></w:trPrChange>"#,
                r#"<w:tcPrChange w:id="8" w:author="A"><w:tcPr><w:cellDel w:id="9" w:author="A"/></w:tcPr></w:tcPrChange>"#,
                true,
            ),
        ] {
            let content = format!(
                "<w:txbxContent><w:tbl><w:tr><w:trPr>{row_mark}</w:trPr><w:tc><w:tcPr>{cell_mark}</w:tcPr><w:p>{marks}</w:p></w:tc></w:tr></w:tbl><w:p/></w:txbxContent>"
            );
            for text_box in [
                format!("<w:pict><v:shape><v:textbox>{content}</v:textbox></v:shape></w:pict>"),
                format!("<w:drawing><wps:wsp><wps:txbx>{content}</wps:txbx></wps:wsp></w:drawing>"),
            ] {
                let body = format!("<w:p><w:r>{text_box}</w:r></w:p>");
                let stays = note_and_comment_7_stay(&body, "", "").await;
                assert_eq!(stays, (is_kept, is_kept), "{row_mark}{cell_mark}: {text_box}");
            }
        }
    }

    /// Notes that refer to themselves or to each other don't keep each other. Only kept content
    /// outside of them does, or that nothing at all leads to them.
    #[tokio::test]
    async fn notes_that_refer_to_each_other_do_not_outlive_a_deletion() {
        let note = |id: u32| format!(r#"<w:r><w:footnoteReference w:id="{id}"/></w:r>"#);
        let comment = r#"<w:r><w:commentReference w:id="7"/></w:r>"#;
        let deleted_row = format!(
            r#"<w:tbl><w:tr><w:trPr><w:del w:id="8" w:author="A"/></w:trPr><w:tc><w:p>{}</w:p></w:tc></w:tr></w:tbl>"#,
            note(7)
        );
        let kept = format!("<w:p>{}</w:p>", note(8));
        let itself = (format!("{}{comment}", note(7)), String::new());
        let each_other = (
            note(8),
            format!(
                r#"<w:footnote w:id="8"><w:p><w:r><w:t>Next note</w:t></w:r>{}{comment}</w:p></w:footnote>"#,
                note(7)
            ),
        );
        for ((in_note, other_notes), body, is_kept) in [
            (&itself, deleted_row.clone(), false),
            (&itself, String::new(), true),
            (&each_other, deleted_row.clone(), false),
            (&each_other, format!("{deleted_row}{kept}"), true),
            (&each_other, String::new(), true),
        ] {
            let stays = note_and_comment_7_stay(&body, in_note, other_notes).await;
            assert_eq!(stays, (is_kept, is_kept), "{body} with {in_note}");
        }
    }

    /// The separator lines above the notes are not written, so what they refer to doesn't count.
    #[tokio::test]
    async fn a_reference_in_a_note_separator_keeps_nothing() {
        let content =
            r#"<w:p><w:r><w:separator/><w:footnoteReference w:id="7"/><w:commentReference w:id="7"/></w:r></w:p>"#;
        for (note, is_kept) in [
            (r#"w:id="-1""#, false),
            (r#"w:id="5" w:type="continuationSeparator""#, false),
            (r#"w:id="5""#, true),
        ] {
            let other_note = format!("<w:footnote {note}>{content}</w:footnote>");
            let body = format!(r#"{DELETED_MARKS}<w:p><w:r><w:footnoteReference w:id="5"/></w:r></w:p>"#);
            let stays = note_and_comment_7_stay(&body, "", &other_note).await;
            assert_eq!(stays, (is_kept, is_kept), "{note}");
        }
    }

    /// `<w:footnoteReference w:id="3"></w:footnoteReference>` is the same reference as the
    /// self-closing one, and `&#51;` is the same id as `3`.
    #[tokio::test]
    async fn every_xml_form_of_a_note_or_comment_reference_reads_the_same() {
        const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
        let note = |kind: &str| {
            format!(
                r#"<w:{kind}s {NS}><w:{kind} w:id="3" w:author="A"><w:p><w:r><w:t>The {kind}</w:t></w:r></w:p></w:{kind}></w:{kind}s>"#
            )
        };
        let mut texts = Vec::new();
        for (attributes, is_paired) in [(r#"w:id="3""#, false), (r#"w:id="3""#, true), (r#"w:id="&#51;""#, true)] {
            let reference = |kind: &str| {
                let end = if is_paired {
                    format!("></w:{kind}Reference>")
                } else {
                    "/>".to_string()
                };
                format!("<w:r><w:t>Before the {kind}</w:t><w:{kind}Reference {attributes}{end}</w:r>")
            };
            let document = format!(
                "<w:document {NS}><w:body><w:p>{}</w:p><w:p>{}</w:p><w:p>{}</w:p></w:body></w:document>",
                reference("footnote"),
                reference("endnote"),
                reference("comment")
            );
            let data = build_test_docx_with_files(
                &document,
                &[
                    ("word/footnotes.xml", &note("footnote")),
                    ("word/endnotes.xml", &note("endnote")),
                    ("word/comments.xml", &note("comment")),
                ],
            );
            let internal = DocxExtractor::new()
                .extract_content(&data, DOCX_MIME, &ExtractionConfig::default())
                .await
                .unwrap();
            texts.push(crate::rendering::render_plain(&internal));
        }
        let expected = "Before the footnote[^1]";
        assert!(
            texts[0].contains(expected) && texts[0].contains("The comment"),
            "{}",
            texts[0]
        );
        assert_eq!(texts[1], texts[0]);
        assert_eq!(texts[2], texts[0]);
    }

    #[tokio::test]
    async fn test_footnote_and_endnote_with_the_same_id_stay_apart() {
        // Word numbers footnotes and endnotes independently. Keyed `fn1` alike,
        // endnote 1 replaced footnote 1 in every rendered list of notes.
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>Text with a footnote</w:t></w:r>
      <w:r><w:footnoteReference w:id="1"/></w:r>
      <w:r><w:t> and an endnote</w:t></w:r>
      <w:r><w:endnoteReference w:id="1"/></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:footnote>
  <w:footnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:footnote>
  <w:footnote w:id="1"><w:p><w:r><w:t>The footnote.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;

        let endnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:endnote w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:endnote>
  <w:endnote w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:endnote>
  <w:endnote w:id="1"><w:p><w:r><w:t>The endnote.</w:t></w:r></w:p></w:endnote>
</w:endnotes>"#;

        let data = build_test_docx_with_parts(
            document_xml,
            None,
            Some(footnotes_xml),
            Some(endnotes_xml),
            None,
            None,
            None,
        );
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();

        let anchors = |kind: crate::types::internal::ElementKind| {
            internal
                .elements
                .iter()
                .filter(|e| e.kind == kind)
                .filter_map(|e| e.anchor.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            anchors(crate::types::internal::ElementKind::FootnoteRef),
            ["fn1", "en1"]
        );
        assert_eq!(
            anchors(crate::types::internal::ElementKind::FootnoteDefinition),
            ["fn1", "en1"]
        );

        let result = crate::extraction::derive::derive_extraction_result(
            internal,
            false,
            crate::core::config::OutputFormat::Markdown,
        );
        assert!(
            result.content.contains("The footnote."),
            "footnote text missing: {}",
            result.content
        );
        assert!(
            result.content.contains("The endnote."),
            "endnote text missing: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn test_full_extraction_with_style_based_headings() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="CustomTitle"/></w:pPr><w:r><w:t>Custom Title</w:t></w:r></w:p>
    <w:p><w:r><w:t>Body text.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="CustomTitle">
    <w:name w:val="Custom Title"/>
    <w:pPr><w:outlineLvl w:val="0"/></w:pPr>
  </w:style>
</w:styles>"#;

        let data = build_test_docx_with_parts(document_xml, Some(styles_xml), None, None, None, None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("Custom Title"),
            "Style-based heading text should be present: {}",
            result.content
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        use crate::types::NodeContent;
        let h1_nodes: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| matches!(n.content, NodeContent::Heading { level: 1, .. }))
            .collect();
        assert!(
            !h1_nodes.is_empty(),
            "Should have h1 heading node from style-based heading"
        );
    }

    #[tokio::test]
    async fn test_paragraph_style_name_reaches_element_metadata() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Quote1"/></w:pPr><w:r><w:t>A quoted paragraph.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="Quote1">
    <w:name w:val="Intense Quote"/>
  </w:style>
</w:styles>"#;

        let data = build_test_docx_with_parts(document_xml, Some(styles_xml), None, None, None, None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();

        let elements = crate::extraction::transform::convert_internal_elements_to_elements(&internal_doc);
        let quoted = elements
            .iter()
            .find(|e| e.text.contains("A quoted paragraph."))
            .expect("quoted paragraph element should be present");
        // Unfixed code never calls `resolve_style_name` / `merge_attribute`, so
        // `metadata.additional` has no "style_name" key here (empty map).
        assert_eq!(
            quoted.metadata.additional.get(STYLE_NAME_ATTRIBUTE),
            Some(&"Intense Quote".to_string()),
            "resolved w:pStyle name should surface as element metadata: {:?}",
            quoted.metadata.additional
        );
    }

    /// A Word-generated table of contents wrapped in a `w:sdt` structured document tag,
    /// followed by the heading its single entry points at (#1452).
    const TOC_SDT_DOCUMENT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:sdt>
      <w:sdtPr>
        <w:docPartObj>
          <w:docPartGallery w:val="Table of Contents"/>
          <w:docPartUnique/>
        </w:docPartObj>
      </w:sdtPr>
      <w:sdtContent>
        <w:p><w:hyperlink w:anchor="_Toc100"><w:r><w:t>Introduction</w:t></w:r></w:hyperlink></w:p>
      </w:sdtContent>
    </w:sdt>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:bookmarkStart w:id="1" w:name="_Toc100"/>
      <w:r><w:t>Introduction</w:t></w:r>
      <w:bookmarkEnd w:id="1"/>
    </w:p>
    <w:p><w:r><w:t>Body text.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

    async fn extract_docx_internal_document(data: &[u8]) -> crate::types::internal::InternalDocument {
        DocxExtractor::new()
            .extract_content(
                data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig {
                    include_document_structure: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
    }

    /// End-to-end proof, through the reporter's document-structure shape, that a
    /// style-carried `w:numId` (no direct paragraph numbering) produces one list
    /// with three items rather than three plain paragraphs (GH#1663).
    #[tokio::test]
    async fn style_carried_numbering_produces_a_list_in_the_document_structure() {
        use crate::types::internal::ElementKind;
        let styles_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>
  <w:style w:type="paragraph" w:styleId="ListBullet">
    <w:name w:val="List Bullet"/><w:basedOn w:val="Normal"/>
    <w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr>
  </w:style>
</w:styles>"#;
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
  <w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>One</w:t></w:r></w:p>
  <w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>Two</w:t></w:r></w:p>
  <w:p><w:pPr><w:pStyle w:val="ListBullet"/></w:pPr><w:r><w:t>Three</w:t></w:r></w:p>
</w:body></w:document>"#;
        let data = build_test_docx_with_parts(document_xml, Some(styles_xml), None, None, None, None, None);
        let internal_doc = extract_docx_internal_document(&data).await;
        let kinds: Vec<&ElementKind> = internal_doc.elements.iter().map(|e| &e.kind).collect();
        let list_starts = kinds
            .iter()
            .filter(|k| matches!(k, ElementKind::ListStart { .. }))
            .count();
        let list_items = kinds
            .iter()
            .filter(|k| matches!(k, ElementKind::ListItem { .. }))
            .count();
        let paragraphs = kinds.iter().filter(|k| matches!(k, ElementKind::Paragraph)).count();
        assert_eq!((list_starts, list_items, paragraphs), (1, 3, 0), "elements: {kinds:?}");
    }

    async fn assert_block_after_nested_list_is_top_level(block: &str, inject_placeholders: bool) {
        use crate::types::internal::ElementKind;
        let document_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
            xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Outer</w:t></w:r></w:p>
  <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>Inner</w:t></w:r></w:p>
  {block}
  <w:p><w:r><w:t>After</w:t></w:r></w:p>
</w:body></w:document>"#
        );
        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
</Relationships>"#;
        let data = build_test_docx_with_parts(&document_xml, None, None, None, None, None, Some(rels_xml));
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                extract_images: false,
                inject_placeholders,
                ..Default::default()
            }),
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();

        let elements = &internal_doc.elements;
        let starts = elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::ListStart { .. }))
            .count();
        let ends = elements
            .iter()
            .filter(|e| matches!(e.kind, ElementKind::ListEnd))
            .count();
        assert_eq!((starts, ends), (2, 2), "elements: {elements:?}");

        let inner = elements.iter().position(|e| e.text == "Inner").unwrap();
        let after_list: Vec<_> = elements[inner + 1..]
            .iter()
            .filter(|e| !matches!(e.kind, ElementKind::ListEnd))
            .collect();
        assert!(after_list.len() >= 2, "elements: {elements:?}");
        assert!(after_list.iter().all(|e| e.depth == 0), "elements: {elements:?}");
    }

    #[tokio::test]
    async fn table_after_nested_list_is_not_inside_the_list() {
        let table = r#"<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Region</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#;
        assert_block_after_nested_list_is_top_level(table, false).await;
    }

    #[tokio::test]
    async fn text_box_after_nested_list_is_not_inside_the_list() {
        let text_box = r#"<w:p><w:r><w:drawing><wp:inline>
  <wp:extent cx="100000" cy="100000"/><wp:docPr id="2" name="Text Box 1"/>
  <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
    <wps:wsp><wps:txbx><w:txbxContent><w:p><w:r><w:t>Boxed</w:t></w:r></w:p></w:txbxContent></wps:txbx></wps:wsp>
  </a:graphicData></a:graphic>
</wp:inline></w:drawing></w:r></w:p>"#;
        assert_block_after_nested_list_is_top_level(text_box, false).await;
    }

    #[tokio::test]
    async fn image_after_nested_list_is_not_inside_the_list() {
        let image = r#"<w:p><w:r><w:drawing><wp:inline>
  <wp:extent cx="914400" cy="457200"/><wp:docPr id="1" name="Chart"/>
  <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
    <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
  </a:graphicData></a:graphic>
</wp:inline></w:drawing></w:r></w:p>"#;
        assert_block_after_nested_list_is_top_level(image, true).await;
    }

    #[tokio::test]
    async fn test_sdt_table_of_contents_marks_its_entries() {
        let data = build_test_docx_with_parts(TOC_SDT_DOCUMENT_XML, None, None, None, None, None, None);
        let internal_doc = extract_docx_internal_document(&data).await;
        let elements = crate::extraction::transform::convert_internal_elements_to_elements(&internal_doc);

        let introductions: Vec<_> = elements.iter().filter(|e| e.text.trim() == "Introduction").collect();
        assert_eq!(
            introductions.len(),
            2,
            "expected the TOC entry and the heading it points at: {:?}",
            elements.iter().map(|e| &e.text).collect::<Vec<_>>()
        );

        // Unfixed code never looks at `w:sdt`/`w:docPartGallery`, so no element carries
        // the marker and `get("toc_entry")` is `None` here.
        assert_eq!(
            introductions[0].metadata.additional.get(TOC_ENTRY_ATTRIBUTE),
            Some(&"true".to_string()),
            "the sdt-wrapped TOC entry should be marked: {:?}",
            introductions[0].metadata.additional
        );
        assert_eq!(
            introductions[1].metadata.additional.get(TOC_ENTRY_ATTRIBUTE),
            None,
            "the heading the TOC points at is not itself a TOC entry"
        );
    }

    #[tokio::test]
    async fn test_bare_toc_field_code_marks_its_entries() {
        // No `w:sdt`: the `TOC` field code is the only marker. The first entry's paragraph
        // is where the field begins, the second holds a nested `PAGEREF` field (whose `end`
        // must not close the TOC) and then the TOC field's own `end`.
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve">TOC \o "1-3" \h \z \u</w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:hyperlink w:anchor="_Toc200"><w:r><w:t>First section</w:t></w:r></w:hyperlink>
    </w:p>
    <w:p>
      <w:hyperlink w:anchor="_Toc201"><w:r><w:t>Second section</w:t></w:r></w:hyperlink>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve">PAGEREF _Toc201 \h</w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>2</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p>
    <w:p><w:r><w:t>Body text outside the TOC.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, None, None, None);
        let internal_doc = extract_docx_internal_document(&data).await;
        let elements = crate::extraction::transform::convert_internal_elements_to_elements(&internal_doc);

        let first_entry = elements
            .iter()
            .find(|e| e.text.contains("First section"))
            .expect("first TOC entry element");
        let second_entry = elements
            .iter()
            .find(|e| e.text.contains("Second section"))
            .expect("second TOC entry element");
        let body = elements
            .iter()
            .find(|e| e.text.contains("Body text outside"))
            .expect("post-TOC body element");

        // Unfixed code accumulates the `TOC` instruction into `field_instruction` and
        // discards it, so `get("toc_entry")` is `None` for both entries.
        assert_eq!(
            first_entry.metadata.additional.get(TOC_ENTRY_ATTRIBUTE),
            Some(&"true".to_string()),
            "the entry whose paragraph opens the TOC field should be marked"
        );
        assert_eq!(
            second_entry.metadata.additional.get(TOC_ENTRY_ATTRIBUTE),
            Some(&"true".to_string()),
            "a nested PAGEREF field's end must not close the TOC region"
        );
        assert_eq!(
            body.metadata.additional.get(TOC_ENTRY_ATTRIBUTE),
            None,
            "content after the TOC field's end is not part of the TOC"
        );
    }

    #[tokio::test]
    async fn test_toc_entry_anchor_resolves_to_a_toc_entry_relationship() {
        use crate::types::document_structure::RelationshipKind as PublicRelationshipKind;

        let data = build_test_docx_with_parts(TOC_SDT_DOCUMENT_XML, None, None, None, None, None, None);
        let internal_doc = extract_docx_internal_document(&data).await;
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        // Unfixed code reads only `r:id` on `w:hyperlink`, so the `w:anchor` jump produces
        // no link at all and `doc.relationships` is empty — this fails with `0`.
        let toc_relationships: Vec<_> = doc
            .relationships
            .iter()
            .filter(|rel| rel.kind == PublicRelationshipKind::TocEntry)
            .collect();
        assert_eq!(
            toc_relationships.len(),
            1,
            "expected one TocEntry relationship, got: {:?}",
            doc.relationships
        );

        // Hierarchical derivation represents a heading as the Group it heads, with the
        // Heading itself as that group's first child (`derive.rs`), and `elem_to_node`
        // maps the heading element to the GROUP. So a bookmark on a heading resolves to
        // the section, which is the correct destination for a table-of-contents entry --
        // following it should land on the whole section, not just its title line.
        let target = &doc.nodes[toc_relationships[0].target.0 as usize];
        assert!(
            matches!(
                &target.content,
                crate::types::NodeContent::Group { heading_text: Some(text), .. } if text == "Introduction"
            ),
            "TocEntry should target the section headed by the bookmarked heading, got: {:?}",
            target.content
        );
        let heading_child = &doc.nodes[target.children[0].0 as usize];
        assert!(
            matches!(&heading_child.content, crate::types::NodeContent::Heading { text, .. } if text == "Introduction"),
            "the targeted group's first child should be the heading itself, got: {:?}",
            heading_child.content
        );
    }

    #[tokio::test]
    async fn test_internal_anchor_outside_a_toc_is_an_internal_link() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:hyperlink w:anchor="_Ref9001"><w:r><w:t>see the appendix</w:t></w:r></w:hyperlink></w:p>
    <w:p>
      <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
      <w:bookmarkStart w:id="4" w:name="_Ref9001"/>
      <w:r><w:t>Appendix</w:t></w:r>
      <w:bookmarkEnd w:id="4"/>
    </w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, None, None, None);
        let internal_doc = extract_docx_internal_document(&data).await;
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        // Unfixed code yields no relationship at all here, so this fails with `[]`.
        assert_eq!(
            doc.relationships.len(),
            1,
            "expected one internal link, got: {:?}",
            doc.relationships
        );
        assert_eq!(
            doc.relationships[0].kind,
            crate::types::document_structure::RelationshipKind::InternalLink,
            "an anchor link outside a table of contents stays an InternalLink"
        );
    }

    #[tokio::test]
    async fn test_document_structure_generation() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Title"/></w:pPr><w:r><w:t>Doc Title</w:t></w:r></w:p>
    <w:p><w:r><w:t>A paragraph.</w:t></w:r></w:p>
    <w:tbl>
      <w:tr><w:tc><w:p><w:r><w:t>Cell 1</w:t></w:r></w:p></w:tc></w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>Header</w:t></w:r></w:p>
</w:hdr>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, Some(header_xml), None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.document.is_some(), "DocumentStructure should be populated");
        let doc = result.document.unwrap();

        assert!(!doc.nodes.is_empty(), "Should have document nodes");

        assert!(doc.validate().is_ok(), "DocumentStructure should be valid");

        use crate::types::NodeContent;
        let headings: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| matches!(n.content, NodeContent::Heading { .. }))
            .collect();
        assert!(!headings.is_empty(), "Should have heading nodes");

        let paragraphs: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| matches!(n.content, NodeContent::Paragraph { .. }))
            .collect();
        assert!(!paragraphs.is_empty(), "Should have paragraph nodes");

        let tables: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| matches!(n.content, NodeContent::Table { .. }))
            .collect();
        assert!(!tables.is_empty(), "Should have table nodes");

        use crate::types::ContentLayer;
        let headers: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| n.content_layer == ContentLayer::Header)
            .collect();
        assert!(!headers.is_empty(), "Should have header nodes");
    }

    #[tokio::test]
    async fn test_pages_populated_single_page() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Simple single page document.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("Simple single page document."),
            "Content should contain the document text: {}",
            result.content
        );
        let page_structure = result
            .metadata
            .pages
            .as_ref()
            .expect("non-empty DOCX should report its one-page structure");
        assert_eq!(page_structure.total_count, 1);
        assert_eq!(page_structure.boundaries.len(), 1);
        assert_eq!(result.pages.len(), 1);
        let elements = crate::extraction::transform::transform_extraction_result_to_elements(&result);
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].metadata.page_number, Some(1));
    }

    #[tokio::test]
    async fn should_attribute_docx_elements_to_pages_and_preserve_break_order() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Page one body text</w:t></w:r></w:p>
    <w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:p><w:r><w:t>Page two body text</w:t></w:r></w:p>
    <w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:p><w:r><w:t>Page three body text</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
        let elements = crate::extraction::transform::transform_extraction_result_to_elements(&result);

        assert_eq!(
            elements.iter().map(|element| element.element_type).collect::<Vec<_>>(),
            vec![
                crate::types::ElementType::NarrativeText,
                crate::types::ElementType::PageBreak,
                crate::types::ElementType::NarrativeText,
                crate::types::ElementType::PageBreak,
                crate::types::ElementType::NarrativeText,
            ]
        );
        assert_eq!(
            elements
                .iter()
                .map(|element| element.metadata.page_number)
                .collect::<Vec<_>>(),
            vec![Some(1), Some(1), Some(2), Some(2), Some(3)]
        );
        assert_eq!(
            elements.iter().map(|element| element.text.as_str()).collect::<Vec<_>>(),
            vec![
                "Page one body text",
                "--- PAGE BREAK (page 1 → 2) ---",
                "Page two body text",
                "--- PAGE BREAK (page 2 → 3) ---",
                "Page three body text"
            ]
        );
        assert_eq!(result.pages.len(), 3);
        assert_eq!(result.metadata.pages.as_ref().map(|pages| pages.total_count), Some(3));
    }

    /// GH#1592: a table row that straddles a page boundary gets Word's
    /// `lastRenderedPageBreak` hint written into *every* cell of that row — one
    /// physical break, one hint per cell. Three such rows must report four pages
    /// end-to-end (`metadata.pages.total_count` and the highest element `page_number`),
    /// exactly as three rows with the hint in only their first cell would (the shape
    /// covered by `should_attribute_docx_elements_to_pages_and_preserve_break_order`'s
    /// sibling tests in `extraction::docx::parser`).
    #[tokio::test]
    async fn gh1592_table_row_break_duplicated_into_every_cell_reports_correct_page_count() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>before</w:t></w:r></w:p>
    <w:tbl>
      <w:tblPr></w:tblPr>
      <w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
      <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
          <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r0c0</w:t></w:r></w:p>
        </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
          <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r0c1</w:t></w:r></w:p>
        </w:tc></w:tr>
      <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
          <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r1c0</w:t></w:r></w:p>
        </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
          <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r1c1</w:t></w:r></w:p>
        </w:tc></w:tr>
      <w:tr><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
          <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r2c0</w:t></w:r></w:p>
        </w:tc><w:tc><w:tcPr><w:tcW w:w="2000" w:type="dxa"/></w:tcPr>
          <w:p><w:r><w:lastRenderedPageBreak/></w:r><w:r><w:t>r2c1</w:t></w:r></w:p>
        </w:tc></w:tr>
    </w:tbl>
    <w:p><w:r><w:t>after</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
        let elements = crate::extraction::transform::transform_extraction_result_to_elements(&result);

        assert_eq!(
            result.metadata.pages.as_ref().map(|pages| pages.total_count),
            Some(4),
            "three straddling rows must report four pages, not one collapsed page nor six inflated ones"
        );
        let max_page_number = elements.iter().filter_map(|element| element.metadata.page_number).max();
        assert_eq!(max_page_number, Some(4));
    }

    #[tokio::test]
    async fn test_full_extraction_with_endnotes() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>Text with endnote</w:t></w:r>
      <w:r><w:endnoteReference w:id="2"/></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let endnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:endnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:endnote w:id="0" w:type="separator"><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:endnote>
  <w:endnote w:id="1" w:type="continuationSeparator"><w:p><w:r><w:t>continuation</w:t></w:r></w:p></w:endnote>
  <w:endnote w:id="2"><w:p><w:r><w:t>This is the endnote.</w:t></w:r></w:p></w:endnote>
</w:endnotes>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, Some(endnotes_xml), None, None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("[^1]"),
            "Should have endnote ref: {}",
            result.content
        );
        assert!(
            result.document.as_ref().is_some_and(|doc| doc.nodes.iter().any(
                |n| matches!(&n.content, crate::types::NodeContent::Footnote { text } if text.contains("endnote"))
            )),
            "DocumentStructure should contain endnote node"
        );
        assert!(!result.content.contains("separator"), "Separator should be filtered");
    }

    /// The dates a package states come out as RFC 3339, and text that is no date is kept apart.
    #[tokio::test]
    async fn should_publish_document_dates_as_rfc_3339_or_not_at_all() {
        for (stated, published, kept) in [
            ("2024-01-15T10:30:00", Some("2024-01-15T10:30:00Z"), None),
            ("some Tuesday", None, Some("some Tuesday")),
        ] {
            let core_xml = format!(
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dcterms="http://purl.org/dc/terms/"><dcterms:created>{stated}</dcterms:created><dcterms:modified>{stated}</dcterms:modified></cp:coreProperties>"#
            );
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();
            for (name, xml) in [
                (
                    "[Content_Types].xml",
                    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#,
                ),
                (
                    "word/document.xml",
                    r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body/></w:document>"#,
                ),
                ("docProps/core.xml", core_xml.as_str()),
            ] {
                zip.start_file(name, options).expect("part");
                std::io::Write::write_all(&mut zip, xml.as_bytes()).expect("part bytes");
            }
            let bytes = zip.finish().expect("archive").into_inner();
            let document = DocxExtractor::new()
                .extract_content(
                    &bytes,
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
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

    #[tokio::test]
    async fn test_typed_metadata_fields_populated() {
        use std::io::Write;
        let buf = Vec::new();
        let cursor = std::io::Cursor::new(buf);
        let mut zip = zip::ZipWriter::new(cursor);
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();

        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#).unwrap();

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Content</w:t></w:r></w:p></w:body>
</w:document>"#,
        )
        .unwrap();

        zip.start_file("docProps/core.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                   xmlns:dc="http://purl.org/dc/elements/1.1/"
                   xmlns:dcterms="http://purl.org/dc/terms/">
  <dc:title>My Document</dc:title>
  <dc:creator>Jane Doe</dc:creator>
  <dc:subject>Test Subject</dc:subject>
  <cp:lastModifiedBy>John Smith</cp:lastModifiedBy>
  <dcterms:created>2024-01-15T10:30:00Z</dcterms:created>
  <dcterms:modified>2024-02-20T14:45:00Z</dcterms:modified>
  <dc:language>en-US</dc:language>
</cp:coreProperties>"#,
        )
        .unwrap();

        let data = zip.finish().unwrap().into_inner();

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert_eq!(result.metadata.title.as_deref(), Some("My Document"));
        assert_eq!(result.metadata.subject.as_deref(), Some("Test Subject"));
        assert_eq!(result.metadata.authors, Some(vec!["Jane Doe".to_string()]));
        assert_eq!(result.metadata.created_by.as_deref(), Some("Jane Doe"));
        assert_eq!(result.metadata.modified_by.as_deref(), Some("John Smith"));
        assert_eq!(result.metadata.created_at.as_deref(), Some("2024-01-15T10:30:00Z"));
        assert_eq!(result.metadata.modified_at.as_deref(), Some("2024-02-20T14:45:00Z"));
        assert_eq!(result.metadata.language.as_deref(), Some("en-US"));

        assert!(
            result.metadata.additional.get("title").is_none(),
            "title should not be in additional"
        );
        assert!(
            result.metadata.additional.get("created_by").is_none(),
            "created_by should not be in additional"
        );
    }

    #[tokio::test]
    async fn test_images_none_when_extraction_disabled() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>No images.</w:t></w:r></w:p></w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.images.is_empty(),
            "Images should be None when extraction is disabled"
        );
    }

    #[test]
    fn should_keep_a_multi_paragraph_cell_on_one_markdown_row() {
        use crate::extraction::docx::parser::{Paragraph, Run, Table as DocxTable, TableCell, TableRow};

        let paragraphs = ["One", "Two"]
            .map(|text| {
                let mut paragraph = Paragraph::new();
                paragraph.add_run(Run::new(text.to_string()));
                paragraph
            })
            .to_vec();
        let mut table = DocxTable::new();
        table.rows.push(TableRow {
            cells: vec![TableCell {
                paragraphs,
                ..Default::default()
            }],
            ..Default::default()
        });

        assert_eq!(table.to_markdown(), "| One<br>Two |\n| ---------- |");
    }

    #[test]
    fn test_vertical_merge_renders_empty_cells() {
        use crate::extraction::docx::parser::{Paragraph, Run, Table as DocxTable, TableCell, TableRow};
        use crate::extraction::docx::table::{CellProperties, RowProperties, VerticalMerge};

        let mut table = DocxTable::new();

        let mut row1 = TableRow {
            properties: Some(RowProperties {
                is_header: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut cell1 = TableCell::default();
        let mut p1 = Paragraph::new();
        p1.add_run(Run::new("Name".to_string()));
        cell1.paragraphs.push(p1);
        row1.cells.push(cell1);

        let mut cell2 = TableCell {
            properties: Some(CellProperties {
                v_merge: Some(VerticalMerge::Restart),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut p2 = Paragraph::new();
        p2.add_run(Run::new("Score".to_string()));
        cell2.paragraphs.push(p2);
        row1.cells.push(cell2);
        table.rows.push(row1);

        let mut row2 = TableRow::default();
        let mut cell3 = TableCell::default();
        let mut p3 = Paragraph::new();
        p3.add_run(Run::new("Alice".to_string()));
        cell3.paragraphs.push(p3);
        row2.cells.push(cell3);

        let mut cell4 = TableCell {
            properties: Some(CellProperties {
                v_merge: Some(VerticalMerge::Continue),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut p4 = Paragraph::new();
        p4.add_run(Run::new("Should be hidden".to_string()));
        cell4.paragraphs.push(p4);
        row2.cells.push(cell4);
        table.rows.push(row2);

        let md = table.to_markdown();
        assert!(md.contains("Score"), "Restart cell should show content");
        assert!(
            !md.contains("Should be hidden"),
            "Continue cell should be empty: {}",
            md
        );
        assert!(md.contains("Alice"), "Normal cell should show content");
    }

    #[tokio::test]
    async fn test_drawing_image_placeholder_in_markdown() {
        use crate::extraction::docx::drawing::{DocProperties, Drawing, DrawingType};
        use crate::extraction::docx::parser::{Document, DocumentElement, Paragraph, Run};

        let mut doc = Document::new();

        let mut para = Paragraph::new();
        para.add_run(Run::new("Before image.".to_string()));
        let p_idx = doc.paragraphs.len();
        doc.paragraphs.push(para);
        doc.elements.push(DocumentElement::Paragraph(p_idx));

        let drawing = Drawing {
            drawing_type: DrawingType::Inline,
            extent: None,
            doc_properties: Some(DocProperties {
                id: Some("1".to_string()),
                name: Some("Picture 1".to_string()),
                description: Some("A test image".to_string()),
            }),
            image_ref: Some("rId1".to_string()),
            text_box_content: None,
        };
        let d_idx = doc.drawings.len();
        doc.drawings.push(drawing);
        doc.elements.push(DocumentElement::Drawing(d_idx));

        let mut para2 = Paragraph::new();
        para2.add_run(Run::new("After image.".to_string()));
        let p2_idx = doc.paragraphs.len();
        doc.paragraphs.push(para2);
        doc.elements.push(DocumentElement::Paragraph(p2_idx));

        let md = doc.to_markdown(true);
        assert!(
            md.contains("![A test image](image)"),
            "Should have image placeholder: {}",
            md
        );
        assert!(md.contains("Before image."), "Should have text before");
        assert!(md.contains("After image."), "Should have text after");
    }

    /// Regression test for issue #484: image placeholders must appear even with
    /// default (Plain) output format when extract_images is enabled.
    #[tokio::test]
    async fn test_image_placeholder_with_default_output_format() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r><w:t>Text before image.</w:t></w:r></w:p>
    <w:p><w:r>
      <w:drawing>
        <wp:inline>
          <wp:extent cx="914400" cy="914400"/>
          <wp:docPr id="1" name="Picture 1" descr="Test image"/>
          <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
            <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
          </a:graphicData></a:graphic>
        </wp:inline>
      </w:drawing>
    </w:r></w:p>
    <w:p><w:r><w:t>Text after image.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let docx_bytes = build_test_docx(document_xml);

        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            ..Default::default()
        };

        let extractor = DocxExtractor::new();
        let result = extractor
            .extract_content(
                &docx_bytes,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(
            result.content.contains("Text before image."),
            "Should contain text before image: {}",
            result.content
        );
        assert!(
            result.content.contains("Text after image."),
            "Should contain text after image: {}",
            result.content
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        use crate::types::NodeContent;
        let image_nodes: Vec<_> = doc
            .nodes
            .iter()
            .filter(|n| matches!(n.content, NodeContent::Image { .. }))
            .collect();
        assert!(!image_nodes.is_empty(), "Should have image nodes in DocumentStructure");
    }

    #[tokio::test]
    async fn test_docx_metadata_format_field() {
        use std::io::Write;
        let buf = Vec::new();
        let cursor = std::io::Cursor::new(buf);
        let mut zip = zip::ZipWriter::new(cursor);
        let options: zip::write::FileOptions<()> = zip::write::FileOptions::default();

        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#).unwrap();

        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Content</w:t></w:r></w:p></w:body>
</w:document>"#,
        )
        .unwrap();

        zip.start_file("docProps/core.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
                   xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>Format Test</dc:title>
</cp:coreProperties>"#,
        )
        .unwrap();

        zip.start_file("docProps/app.xml", options).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/extended-properties">
  <Pages>3</Pages>
  <Words>500</Words>
</Properties>"#,
        )
        .unwrap();

        let data = zip.finish().unwrap().into_inner();

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            ..Default::default()
        };
        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);

        assert!(result.metadata.format.is_some(), "Format should be populated");
        match result.metadata.format.as_ref().unwrap() {
            FormatMetadata::Docx(docx_meta) => {
                assert!(docx_meta.core_properties.is_some(), "Core properties should be present");
                let core = docx_meta.core_properties.as_ref().unwrap();
                assert_eq!(core.title.as_deref(), Some("Format Test"));

                assert!(docx_meta.app_properties.is_some(), "App properties should be present");
                let app = docx_meta.app_properties.as_ref().unwrap();
                assert_eq!(app.pages, Some(3));
                assert_eq!(app.words, Some(500));
            }
            _ => panic!("Expected FormatMetadata::Docx"),
        }
    }

    /// Document XML with one insertion (w:ins), one deletion (w:del), and one
    /// format change (w:rPrChange), each carrying w:id / w:author / w:date.
    const TRACK_CHANGES_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t xml:space="preserve">Original text. </w:t></w:r>
      <w:ins w:id="1" w:author="Alice" w:date="2024-03-15T10:00:00Z">
        <w:r><w:t>inserted content</w:t></w:r>
      </w:ins>
    </w:p>
    <w:p>
      <w:del w:id="2" w:author="Bob" w:date="2024-03-16T14:30:00Z">
        <w:r><w:delText>deleted text</w:delText></w:r>
      </w:del>
      <w:r><w:t>Remaining text.</w:t></w:r>
    </w:p>
    <w:p>
      <w:r>
        <w:rPr>
          <w:rPrChange w:id="3" w:author="Carol" w:date="2024-03-17T09:15:00Z">
            <w:rPr><w:b/></w:rPr>
          </w:rPrChange>
          <w:i/>
        </w:rPr>
        <w:t>Format-changed text.</w:t>
      </w:r>
    </w:p>
  </w:body>
</w:document>"#;

    #[tokio::test]
    async fn should_extract_correct_revision_count_from_track_changes_docx() {
        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let revisions = result.revisions;
        assert_eq!(revisions.len(), 3, "expected 3 revisions (1 ins + 1 del + 1 rPrChange)");
    }

    #[tokio::test]
    async fn should_extract_revision_authors_timestamps_and_kinds() {
        use crate::types::revisions::RevisionKind;

        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let revisions = result.revisions;

        let ins = revisions.iter().find(|r| r.kind == RevisionKind::Insertion).unwrap();
        assert_eq!(ins.author.as_deref(), Some("Alice"));
        assert_eq!(ins.timestamp.as_deref(), Some("2024-03-15T10:00:00Z"));
        assert_eq!(ins.revision_id, "1");

        let del = revisions.iter().find(|r| r.kind == RevisionKind::Deletion).unwrap();
        assert_eq!(del.author.as_deref(), Some("Bob"));
        assert_eq!(del.timestamp.as_deref(), Some("2024-03-16T14:30:00Z"));
        assert_eq!(del.revision_id, "2");

        let fmt = revisions.iter().find(|r| r.kind == RevisionKind::FormatChange).unwrap();
        assert_eq!(fmt.author.as_deref(), Some("Carol"));
        assert_eq!(fmt.timestamp.as_deref(), Some("2024-03-17T09:15:00Z"));
        assert_eq!(fmt.revision_id, "3");
    }

    #[tokio::test]
    async fn should_capture_format_change_property_delta() {
        use crate::types::revisions::RevisionKind;

        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let revisions = result.revisions;
        let fmt = revisions.iter().find(|r| r.kind == RevisionKind::FormatChange).unwrap();
        assert!(fmt.delta.content.is_empty());
        assert!(fmt.delta.table_changes.is_empty());
        assert!(
            fmt.delta.property_changes.iter().any(|change| {
                change.name == "bold" && change.from.as_deref() == Some("true") && change.to.as_deref() == Some("false")
            }),
            "expected bold delta in {:?}",
            fmt.delta.property_changes
        );
        assert!(
            fmt.delta.property_changes.iter().any(|change| {
                change.name == "italic" && change.from.is_none() && change.to.as_deref() == Some("true")
            }),
            "expected italic delta in {:?}",
            fmt.delta.property_changes
        );
    }

    #[tokio::test]
    async fn should_include_inserted_text_and_exclude_deleted_text_in_content() {
        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        assert!(
            result.content.contains("inserted content"),
            "inserted text must appear in accepted-changes content: {}",
            result.content
        );
        assert!(
            !result.content.contains("deleted text"),
            "deleted text must not appear in accepted-changes content: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn should_capture_insertion_delta_text_in_revision() {
        use crate::types::revisions::{DiffLine, RevisionKind};

        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let revisions = result.revisions;
        let ins = revisions.iter().find(|r| r.kind == RevisionKind::Insertion).unwrap();
        assert!(
            ins.delta
                .content
                .iter()
                .any(|l| matches!(l, DiffLine::Added(t) if t == "inserted content")),
            "insertion delta should contain Added(\"inserted content\")"
        );
    }

    #[tokio::test]
    async fn should_capture_deletion_delta_text_in_revision() {
        use crate::types::revisions::DiffLine;

        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let revisions = result.revisions;
        let del = revisions
            .iter()
            .find(|r| r.kind == crate::types::revisions::RevisionKind::Deletion)
            .unwrap();
        assert!(
            del.delta
                .content
                .iter()
                .any(|l| matches!(l, DiffLine::Removed(t) if t == "deleted text")),
            "deletion delta should contain Removed(\"deleted text\")"
        );
    }

    #[tokio::test]
    async fn should_assign_paragraph_anchor_indices_to_revisions() {
        use crate::types::revisions::{RevisionAnchor, RevisionKind};

        let data = build_test_docx(TRACK_CHANGES_XML);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let revisions = result.revisions;

        let ins = revisions.iter().find(|r| r.kind == RevisionKind::Insertion).unwrap();
        assert!(
            matches!(ins.anchor, Some(RevisionAnchor::Paragraph { index: 0 })),
            "insertion anchor should be Paragraph {{ index: 0 }}, got {:?}",
            ins.anchor
        );

        let del = revisions.iter().find(|r| r.kind == RevisionKind::Deletion).unwrap();
        assert!(
            matches!(del.anchor, Some(RevisionAnchor::Paragraph { index: 1 })),
            "deletion anchor should be Paragraph {{ index: 1 }}, got {:?}",
            del.anchor
        );

        let fmt = revisions.iter().find(|r| r.kind == RevisionKind::FormatChange).unwrap();
        assert!(
            matches!(fmt.anchor, Some(RevisionAnchor::Paragraph { index: 2 })),
            "format-change anchor should be Paragraph {{ index: 2 }}, got {:?}",
            fmt.anchor
        );
    }

    #[tokio::test]
    async fn should_return_none_revisions_for_document_without_track_changes() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>No track changes here.</w:t></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        assert!(
            result.revisions.is_empty(),
            "revisions should be None for a document without track-changes markup"
        );
    }

    // --- Issue #81: text-box text, drawing alt-text fallback, and drawing dimensions ---

    #[tokio::test]
    async fn test_issue_81_textbox_alt_text_fallback_and_dimensions() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
            xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r><w:drawing>
      <wp:inline>
        <wp:extent cx="914400" cy="457200"/>
        <wp:docPr id="1" name="My Picture"/>
        <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
          <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
        </a:graphicData></a:graphic>
      </wp:inline>
    </w:drawing></w:r></w:p>
    <w:p><w:r><w:drawing>
      <wp:inline>
        <wp:extent cx="100000" cy="100000"/>
        <wp:docPr id="2" name="Text Box 1"/>
        <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
          <wps:wsp><wps:txbx><w:txbxContent>
            <w:p><w:r><w:t>Textbox message here.</w:t></w:r></w:p>
          </w:txbxContent></wps:txbx></wps:wsp>
        </a:graphicData></a:graphic>
      </wp:inline>
    </w:drawing></w:r></w:p>
  </w:body>
</w:document>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.png"/>
</Relationships>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, None, None, Some(rels_xml));
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            images: Some(ImageExtractionConfig {
                extract_images: false,
                inject_placeholders: true,
                ..Default::default()
            }),
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        let image_node = doc
            .nodes
            .iter()
            .find(|n| matches!(&n.content, NodeContent::Image { .. }))
            .expect("Image node should be present");
        match &image_node.content {
            NodeContent::Image { description, .. } => {
                assert_eq!(
                    description.as_deref(),
                    Some("My Picture"),
                    "alt text should fall back to docPr/@name when @descr is absent"
                );
            }
            _ => unreachable!(),
        }
        let attrs = image_node
            .attributes
            .as_ref()
            .expect("image node should carry attributes");
        assert_eq!(attrs.get("width_inches").map(String::as_str), Some("1.00"));
        assert_eq!(attrs.get("height_inches").map(String::as_str), Some("0.50"));

        let has_textbox_paragraph = doc
            .nodes
            .iter()
            .any(|n| matches!(&n.content, NodeContent::Paragraph { text } if text == "Textbox message here."));
        assert!(
            has_textbox_paragraph,
            "w:txbxContent text should be extracted as a paragraph; nodes: {:?}",
            doc.nodes
        );
    }

    #[tokio::test]
    async fn test_issue_81_vml_textbox_fallback_not_duplicated_with_choice() {
        // mc:Choice carries the DrawingML text box; mc:Fallback carries the VML
        // equivalent for older readers. Both must not surface the text twice.
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
            xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
            xmlns:v="urn:schemas-microsoft-com:vml">
  <w:body>
    <w:p><w:r>
      <mc:AlternateContent>
        <mc:Choice Requires="wps">
          <w:drawing><wps:wsp><wps:txbx><w:txbxContent>
            <w:p><w:r><w:t>Shared text box body.</w:t></w:r></w:p>
          </w:txbxContent></wps:txbx></wps:wsp></w:drawing>
        </mc:Choice>
        <mc:Fallback>
          <w:pict><v:shape><v:textbox><w:txbxContent>
            <w:p><w:r><w:t>Shared text box body.</w:t></w:r></w:p>
          </w:txbxContent></v:textbox></v:shape></w:pict>
        </mc:Fallback>
      </mc:AlternateContent>
    </w:r></w:p>
    <w:p><w:r>
      <w:pict><v:shape><v:textbox><w:txbxContent>
        <w:p><w:r><w:t>Standalone VML text box.</w:t></w:r></w:p>
      </w:txbxContent></v:textbox></v:shape></w:pict>
    </w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let occurrences = result.content.matches("Shared text box body.").count();
        assert_eq!(
            occurrences, 1,
            "mc:Choice and mc:Fallback must not both surface the same text box text; content: {}",
            result.content
        );
        assert!(
            result.content.contains("Standalone VML text box."),
            "a bare (non-AlternateContent) VML text box should still be extracted; content: {}",
            result.content
        );
    }

    // --- Issue #82: DOCX comments ---

    #[tokio::test]
    async fn test_issue_82_comment_extracted_and_joined_to_reference() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:commentRangeStart w:id="0"/>
      <w:r><w:t>flagged text</w:t></w:r>
      <w:commentRangeEnd w:id="0"/>
      <w:r><w:commentReference w:id="0"/></w:r>
    </w:p>
  </w:body>
</w:document>"#;
        let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0" w:author="Alice"><w:p><w:r><w:t>This needs revision.</w:t></w:r></w:p></w:comment>
</w:comments>"#;

        let data = build_test_docx_with_files(document_xml, &[("word/comments.xml", comments_xml)]);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        assert!(
            internal_doc.processing_warnings.is_empty(),
            "a resolvable comment reference should not produce a warning: {:?}",
            internal_doc.processing_warnings
        );
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        assert!(
            result.content.contains("flagged text"),
            "body text should still be present: {}",
            result.content
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        let has_comment_definition = doc
            .nodes
            .iter()
            .any(|n| matches!(&n.content, NodeContent::Comment { text } if text.contains("This needs revision.")));
        assert!(
            has_comment_definition,
            "comment body should be joined to the reference; nodes: {:?}",
            doc.nodes
        );
    }

    /// Regression for #300: a DOCX reviewer comment must produce
    /// `NodeContent::Comment`, not `NodeContent::Footnote` — the two share the same
    /// marker/definition machinery internally, but a consumer needs to be able to
    /// tell them apart. This also proves the fix does not over-fire: a real
    /// footnote in the same document must still surface as `NodeContent::Footnote`.
    #[tokio::test]
    async fn test_issue_300_docx_comment_produces_comment_not_footnote_node() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:commentRangeStart w:id="0"/>
      <w:r><w:t>flagged text</w:t></w:r>
      <w:commentRangeEnd w:id="0"/>
      <w:r><w:commentReference w:id="0"/></w:r>
    </w:p>
    <w:p><w:r><w:t>See note</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let comments_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0" w:author="Alice"><w:p><w:r><w:t>This needs revision.</w:t></w:r></w:p></w:comment>
</w:comments>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="0"><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="1"><w:p><w:r><w:t>continuation</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2"><w:p><w:r><w:t>This is a real footnote.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;

        let data = build_test_docx_with_files(
            document_xml,
            &[
                ("word/comments.xml", comments_xml),
                ("word/footnotes.xml", footnotes_xml),
            ],
        );
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        let comment_node = doc
            .nodes
            .iter()
            .find(|n| matches!(&n.content, NodeContent::Comment { text } if text.contains("This needs revision.")));
        assert_eq!(
            comment_node.map(|n| &n.content),
            Some(&NodeContent::Comment {
                text: "This needs revision.".to_string()
            }),
            "a DOCX reviewer comment must produce NodeContent::Comment; nodes: {:?}",
            doc.nodes
        );

        let footnote_node = doc.nodes.iter().find(
            |n| matches!(&n.content, NodeContent::Footnote { text } if text.contains("This is a real footnote.")),
        );
        assert_eq!(
            footnote_node.map(|n| &n.content),
            Some(&NodeContent::Footnote {
                text: "This is a real footnote.".to_string()
            }),
            "a real footnote must still produce NodeContent::Footnote (no over-fire); nodes: {:?}",
            doc.nodes
        );

        assert!(
            !doc.nodes
                .iter()
                .any(|n| matches!(&n.content, NodeContent::Footnote { text } if text.contains("This needs revision."))),
            "the comment body must not also surface as a Footnote node; nodes: {:?}",
            doc.nodes
        );
    }

    #[tokio::test]
    async fn test_issue_82_dangling_comment_reference_warns() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>text</w:t></w:r><w:r><w:commentReference w:id="7"/></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed even with a dangling comment reference");

        assert!(
            internal_doc
                .processing_warnings
                .iter()
                .any(|w| w.source == "docx" && w.message.contains('7')),
            "a comment reference with no matching comments.xml entry should warn: {:?}",
            internal_doc.processing_warnings
        );
    }

    // --- Issue #83: headers/footers beyond the old hardcoded 1..=3 range ---

    #[tokio::test]
    async fn test_issue_83_fourth_header_and_footer_discovered_via_relationships() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Body content.</w:t></w:r></w:p></w:body>
</w:document>"#;

        let rels_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header3.xml"/>
  <Relationship Id="rId4" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header4.xml"/>
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer4.xml"/>
</Relationships>"#;

        fn hdr(text: &str) -> String {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:hdr>"#,
                text
            )
        }
        fn ftr(text: &str) -> String {
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><w:ftr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:ftr>"#,
                text
            )
        }

        let h1 = hdr("Header 1 text");
        let h2 = hdr("Header 2 text");
        let h3 = hdr("Header 3 text");
        let h4 = hdr("Header 4 text");
        let f4 = ftr("Footer 4 text");

        let settings = r#"<w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:evenAndOddHeaders/></w:settings>"#;
        let document_xml = document_xml.replace(
            "</w:body>",
            &format!(
                r#"<w:p><w:pPr><w:sectPr xmlns:r="{REL_NS}"><w:headerReference w:type="default" r:id="rId1"/><w:headerReference w:type="first" r:id="rId2"/><w:headerReference w:type="even" r:id="rId3"/><w:titlePg/></w:sectPr></w:pPr></w:p><w:sectPr xmlns:r="{REL_NS}"><w:headerReference w:type="default" r:id="rId4"/><w:footerReference w:type="default" r:id="rId5"/></w:sectPr></w:body>"#
            ),
        );
        let data = build_test_docx_with_files(
            &document_xml,
            &[
                ("word/_rels/document.xml.rels", rels_xml),
                ("word/settings.xml", settings),
                ("word/header1.xml", &h1),
                ("word/header2.xml", &h2),
                ("word/header3.xml", &h3),
                ("word/header4.xml", &h4),
                ("word/footer4.xml", &f4),
            ],
        );
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        for expected in ["Header 1 text", "Header 2 text", "Header 3 text", "Header 4 text"] {
            assert!(
                doc.nodes.iter().any(|n| {
                    n.content_layer == crate::types::ContentLayer::Header
                        && matches!(&n.content, NodeContent::Paragraph { text } if text.contains(expected))
                }),
                "missing header layer node for {:?}; nodes: {:?}",
                expected,
                doc.nodes
            );
        }
        assert!(
            doc.nodes.iter().any(|n| {
                n.content_layer == crate::types::ContentLayer::Footer
                    && matches!(&n.content, NodeContent::Paragraph { text } if text.contains("Footer 4 text"))
            }),
            "missing footer layer node for the 4th footer; nodes: {:?}",
            doc.nodes
        );
    }

    // --- Issue #85: headers/footers/notes converge on the shared body element loop ---

    #[tokio::test]
    async fn test_issue_85_header_table_extracted_via_shared_loop() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Body.</w:t></w:r></w:p></w:body>
</w:document>"#;
        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Cell A</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
</w:hdr>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, Some(header_xml), None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        let header_table = doc.nodes.iter().find(|n| {
            n.content_layer == crate::types::ContentLayer::Header && matches!(&n.content, NodeContent::Table { .. })
        });
        assert!(
            header_table.is_some(),
            "a table inside a header must now be extracted (was previously dropped entirely); nodes: {:?}",
            doc.nodes
        );
        if let Some(NodeContent::Table { grid }) = header_table.map(|n| &n.content) {
            assert_eq!(grid.cells.first().map(|c| c.content.as_str()), Some("Cell A"));
        }
    }

    #[tokio::test]
    async fn tbl_header_row_declares_the_header_row() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:tbl>
      <w:tr><w:trPr><w:tblHeader/></w:trPr>
        <w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Ort</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Anna</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Bonn</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>Between.</w:t></w:r></w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Ben</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Kiel</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Cleo</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Jena</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
    <w:p><w:r><w:t>Between.</w:t></w:r></w:p>
    <w:tbl>
      <w:tr><w:trPr><w:tblHeader w:val="false"/></w:trPr>
        <w:tc><w:p><w:r><w:t>Dora</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Ulm</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Emil</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Hof</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        assert_eq!(
            result
                .tables
                .iter()
                .map(|table| table.columns.clone())
                .collect::<Vec<_>>(),
            [Some(vec!["Name".to_string(), "Ort".to_string()]), None, None]
        );
        let header_flags: Vec<Vec<bool>> = result
            .document
            .expect("DocumentStructure should be present")
            .nodes
            .into_iter()
            .filter_map(|node| match node.content {
                NodeContent::Table { grid } => Some(grid.cells.iter().map(|cell| cell.is_header).collect()),
                _ => None,
            })
            .collect();
        assert_eq!(
            header_flags,
            [
                vec![true, true, false, false],
                vec![false, false, false, false],
                vec![false, false, false, false]
            ]
        );
    }

    #[tokio::test]
    async fn tbl_header_row_in_a_page_header_declares_the_header_row() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Body.</w:t></w:r></w:p></w:body>
</w:document>"#;
        let header_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:tbl>
    <w:tr><w:trPr><w:tblHeader/></w:trPr>
      <w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc>
      <w:tc><w:p><w:r><w:t>Ort</w:t></w:r></w:p></w:tc>
    </w:tr>
    <w:tr>
      <w:tc><w:p><w:r><w:t>Anna</w:t></w:r></w:p></w:tc>
      <w:tc><w:p><w:r><w:t>Bonn</w:t></w:r></w:p></w:tc>
    </w:tr>
  </w:tbl>
</w:hdr>"#;

        let data = build_test_docx_with_parts(document_xml, None, None, None, Some(header_xml), None, None);
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let header_flags: Vec<Vec<bool>> = result
            .document
            .expect("DocumentStructure should be present")
            .nodes
            .into_iter()
            .filter(|node| node.content_layer == crate::types::ContentLayer::Header)
            .filter_map(|node| match node.content {
                NodeContent::Table { grid } => Some(grid.cells.iter().map(|cell| cell.is_header).collect()),
                _ => None,
            })
            .collect();
        assert_eq!(header_flags, [vec![true, true, false, false]]);
    }

    #[tokio::test]
    async fn test_issue_85_footnote_table_flattened_via_shared_loop() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:t>Text with note</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
  </w:body>
</w:document>"#;
        let footnotes_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="0"><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="1"><w:p><w:r><w:t>continuation</w:t></w:r></w:p></w:footnote>
  <w:footnote w:id="2">
    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Note cell text</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
  </w:footnote>
</w:footnotes>"#;

        let data = build_test_docx_with_parts(document_xml, None, Some(footnotes_xml), None, None, None, None);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );
        let doc = result.document.as_ref().expect("DocumentStructure should be present");

        assert!(
            doc.nodes
                .iter()
                .any(|n| { matches!(&n.content, NodeContent::Footnote { text } if text.contains("Note cell text")) }),
            "a table inside a footnote must be flattened into its text (was previously dropped entirely); nodes: {:?}",
            doc.nodes
        );
    }

    // --- Issues #88 / #239: field-code hyperlinks and general field parsing ---

    #[tokio::test]
    async fn test_issue_88_fldchar_hyperlink_url_recovered() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:fldChar w:fldCharType="begin"/></w:r>
      <w:r><w:instrText xml:space="preserve"> HYPERLINK "https://example.com/page" </w:instrText></w:r>
      <w:r><w:fldChar w:fldCharType="separate"/></w:r>
      <w:r><w:t>Example Link</w:t></w:r>
      <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        assert!(
            result.content.contains("Example Link"),
            "visible result text should be kept: {}",
            result.content
        );
        assert!(
            !result.content.contains("HYPERLINK"),
            "field instruction text must not leak into output: {}",
            result.content
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        let has_url_annotation = doc.nodes.iter().any(|n| {
            n.annotations.iter().any(|a| {
                matches!(&a.kind, crate::types::document_structure::AnnotationKind::Link { url, .. } if url == "https://example.com/page")
            })
        });
        assert!(
            has_url_annotation,
            "the HYPERLINK field's URL should be recovered onto the result run; nodes: {:?}",
            doc.nodes
        );
    }

    #[tokio::test]
    async fn test_issue_239_fldsimple_hyperlink_and_generic_field() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:fldSimple w:instr="HYPERLINK &quot;https://example.org/simple&quot;">
      <w:r><w:t>Simple Link</w:t></w:r>
    </w:fldSimple></w:p>
    <w:p><w:fldSimple w:instr="PAGE">
      <w:r><w:t>1</w:t></w:r>
    </w:fldSimple></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            include_document_structure: true,
            ..Default::default()
        };
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction of w:fldSimple fields should not crash");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        assert_eq!(
            result.content.matches('1').count(),
            1,
            "the PAGE field's cached result text must appear exactly once, not be duplicated: {}",
            result.content
        );
        assert!(
            result.content.contains("Simple Link"),
            "the HYPERLINK fldSimple's visible text should be kept: {}",
            result.content
        );

        let doc = result.document.as_ref().expect("DocumentStructure should be present");
        let has_url_annotation = doc.nodes.iter().any(|n| {
            n.annotations.iter().any(|a| {
                matches!(&a.kind, crate::types::document_structure::AnnotationKind::Link { url, .. } if url == "https://example.org/simple")
            })
        });
        assert!(
            has_url_annotation,
            "the fldSimple HYPERLINK's URL should be recovered; nodes: {:?}",
            doc.nodes
        );
    }

    // --- Issue #224: w:sym, w:noBreakHyphen, and w:br (column/textWrapping) ---

    #[tokio::test]
    async fn test_issue_224_symbol_and_nobreakhyphen_and_column_break() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>Value:</w:t></w:r>
      <w:r><w:sym w:font="Wingdings" w:char="F0E0"/></w:r>
      <w:r><w:noBreakHyphen/></w:r>
      <w:r><w:t>after</w:t></w:r>
    </w:p>
    <w:p>
      <w:r><w:t>Col1</w:t></w:r>
      <w:r><w:br w:type="column"/></w:r>
      <w:r><w:t>Col2</w:t></w:r>
    </w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("extraction should succeed");
        assert!(
            internal_doc.processing_warnings.is_empty(),
            "a well-formed w:sym char code should not produce a warning: {:?}",
            internal_doc.processing_warnings
        );
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            false,
            crate::core::config::OutputFormat::Plain,
        );

        let expected = "Value:\u{1F86A}\u{2011}after";
        assert!(
            result.content.contains(expected),
            "w:sym should map to the arrow it shows and w:noBreakHyphen to U+2011: {}",
            result.content
        );
        assert!(
            result.content.contains("Col1\nCol2"),
            "a non-page w:br (column/textWrapping) should insert a newline: {}",
            result.content
        );
    }

    #[tokio::test]
    async fn a_run_in_a_symbol_font_is_read_as_the_characters_it_shows() {
        let run = |properties: &str, text: &str| format!("<w:r><w:rPr>{properties}</w:rPr>{text}</w:r>");
        let font = |name: &str| format!(r#"<w:rFonts w:ascii="{name}" w:hAnsi="{name}"/>"#);
        // The font before a tracked change of the formatting.
        let old_symbol_font = format!(
            r#"<w:rPrChange w:id="1" w:author="A"><w:rPr>{}</w:rPr></w:rPrChange>"#,
            font("Symbol")
        );
        let cases = [
            (run(&font("Symbol"), "<w:t>m</w:t>"), "μ"),
            (run(&font("Symbol"), "<w:t>\u{F06D}</w:t>"), "μ"),
            (run(&font("Symbol"), "<w:t>&#xF06D;</w:t>"), "μ"),
            (run("", r#"<w:sym w:font="Symbol" w:char="F06D"/>"#), "μ"),
            // A start and an end tag instead of the self-closing form.
            (run("", r#"<w:sym w:font="Symbol" w:char="F06D"></w:sym>"#), "μ"),
            (run("", "<w:noBreakHyphen></w:noBreakHyphen>"), "\u{2011}"),
            // An escaped font name is the same font.
            (run("", r#"<w:sym w:font="Wingdings&#x20;2" w:char="F052"/>"#), "☑"),
            (run(&font("Wingdings&#x20;2"), "<w:t>R</w:t>"), "☑"),
            (run(&font("Wingdings 2"), "<w:t>R</w:t>"), "☑"),
            (run(&font("Wingdings"), "<w:t>\u{FE}</w:t>"), "🗹"),
            (run(&font("Symbol"), "<w:t>\u{A0}</w:t>"), "\u{A0}"),
            (run(&font("Arial"), "<w:t>m</w:t>"), "m"),
            (
                run(
                    r#"<w:rFonts w:ascii="Symbol" w:asciiTheme="minorHAnsi"/>"#,
                    "<w:t>m</w:t>",
                ),
                "m",
            ),
            (run(&old_symbol_font, "<w:t>m</w:t>"), "m"),
            (
                format!(
                    r#"<w:ins w:id="2" w:author="A">{}</w:ins>"#,
                    run(&old_symbol_font, "<w:t>m</w:t>")
                ),
                "m",
            ),
        ];
        for (run, expected) in cases {
            let document_xml = format!(
                r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>5</w:t></w:r>{run}<w:r><w:t>g</w:t></w:r></w:p></w:body></w:document>"#
            );
            let internal = DocxExtractor::new()
                .extract_content(&build_test_docx(&document_xml), DOCX_MIME, &ExtractionConfig::default())
                .await
                .unwrap();
            assert_eq!(
                crate::rendering::render_plain(&internal).trim(),
                format!("5{expected}g"),
                "{run}"
            );
        }
    }

    #[tokio::test]
    async fn test_issue_224_unmappable_symbol_warns_and_inserts_placeholder() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p><w:r><w:sym w:font="Wingdings" w:char="ZZZZ"/></w:r></w:p>
  </w:body>
</w:document>"#;

        let data = build_test_docx(document_xml);
        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("an unmappable w:sym must degrade gracefully, not fail extraction");

        assert!(
            internal_doc
                .processing_warnings
                .iter()
                .any(|w| w.source == "docx" && w.message.contains("ZZZZ")),
            "an unmappable w:sym char code should produce a ProcessingWarning: {:?}",
            internal_doc.processing_warnings
        );
    }

    /// GH#639: the archive entry-count ceiling must come from
    /// `config.security_limits.max_files_in_archive`, not a hardcoded constant. A limit
    /// above 10,000 would pass under both the old and new code, so this uses a limit well
    /// below the old hardcoded 10,000 default - only the fixed code reads it.
    #[tokio::test]
    async fn test_docx_extract_content_honours_configured_archive_entry_limit() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body>
</w:document>"#;
        let extra_files: Vec<(String, String)> = (0..5)
            .map(|i| (format!("word/extra_{}.xml", i), "<x/>".to_string()))
            .collect();
        let extra_refs: Vec<(&str, &str)> = extra_files.iter().map(|(p, x)| (p.as_str(), x.as_str())).collect();
        let data = build_test_docx_with_files(document_xml, &extra_refs);

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_files_in_archive: 3,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await;

        assert!(
            result.is_err(),
            "an archive with more entries than the configured max_files_in_archive must be rejected"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains('3'),
            "error should mention the configured limit (3), got: {}",
            err_msg
        );
    }

    /// Sibling of the rejection test above: the same archive shape, but under a
    /// configured limit that comfortably fits it, must still extract successfully.
    #[tokio::test]
    async fn test_docx_extract_content_succeeds_under_configured_archive_entry_limit() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body>
</w:document>"#;
        let extra_files: Vec<(String, String)> = (0..5)
            .map(|i| (format!("word/extra_{}.xml", i), "<x/>".to_string()))
            .collect();
        let extra_refs: Vec<(&str, &str)> = extra_files.iter().map(|(p, x)| (p.as_str(), x.as_str())).collect();
        let data = build_test_docx_with_files(document_xml, &extra_refs);

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig {
            security_limits: Some(crate::security::SecurityLimits {
                max_files_in_archive: 50,
                ..Default::default()
            }),
            ..Default::default()
        };

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await;

        assert!(
            result.is_ok(),
            "an archive within the configured max_files_in_archive must extract successfully: {:?}",
            result.err()
        );
    }

    /// A normal document with no `security_limits` override (the common case) must still
    /// extract successfully under the default `SecurityLimits::max_files_in_archive`.
    #[tokio::test]
    async fn test_docx_extract_content_succeeds_under_default_archive_entry_limit() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello, default limits.</w:t></w:r></w:p></w:body>
</w:document>"#;
        let data = build_test_docx(document_xml);

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await;

        assert!(
            result.is_ok(),
            "a normal document must extract under the default archive entry limit: {:?}",
            result.err()
        );
    }

    /// A DOCX body with a single inline drawing whose blip embeds `rId5`, used by the
    /// forged-declared-size tests below.
    const FORGED_MEDIA_DOCUMENT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r>
      <w:drawing><wp:inline>
        <wp:extent cx="914400" cy="914400"/>
        <wp:docPr id="1" name="Picture 1" descr="Bomb"/>
        <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
          <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
        </a:graphicData></a:graphic>
      </wp:inline></w:drawing>
    </w:r></w:p>
  </w:body>
</w:document>"#;

    const FORGED_MEDIA_RELS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId5" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/bomb.png"/>
</Relationships>"#;

    /// Build a DOCX whose `word/media/bomb.png` member holds `payload` bytes.
    fn build_docx_with_media(payload: &str) -> Vec<u8> {
        build_test_docx_with_files(
            FORGED_MEDIA_DOCUMENT_XML,
            &[
                ("word/_rels/document.xml.rels", FORGED_MEDIA_RELS_XML),
                ("word/media/bomb.png", payload),
            ],
        )
    }

    /// Rewrite `word/media/bomb.png`'s *declared* uncompressed size -- in both the local file
    /// header and the central directory -- to `forged_size`, leaving the deflate stream and the
    /// CRC untouched. The member therefore reads back cleanly and only its size claim is a lie,
    /// which is precisely the shape `Package::open` cannot
    /// see: both read declared sizes out of the central directory and never decompress.
    fn forge_declared_media_size(mut data: Vec<u8>, forged_size: u32) -> Vec<u8> {
        let member: &[u8] = b"word/media/bomb.png";
        let mut patched = 0usize;
        let mut i = 0usize;
        while i + 46 <= data.len() {
            if data[i..i + 4] == *b"PK\x01\x02" {
                let name_len = u16::from_le_bytes([data[i + 28], data[i + 29]]) as usize;
                if i + 46 + name_len <= data.len() && data[i + 46..i + 46 + name_len] == *member {
                    let local_offset =
                        u32::from_le_bytes([data[i + 42], data[i + 43], data[i + 44], data[i + 45]]) as usize;
                    assert!(
                        local_offset + 26 <= data.len() && data[local_offset..local_offset + 4] == *b"PK\x03\x04",
                        "central directory entry must point at a local file header"
                    );
                    data[i + 24..i + 28].copy_from_slice(&forged_size.to_le_bytes());
                    data[local_offset + 22..local_offset + 26].copy_from_slice(&forged_size.to_le_bytes());
                    patched += 1;
                }
            }
            i += 1;
        }
        assert_eq!(
            patched, 1,
            "exactly one central-directory record for the media member must be patched"
        );
        data
    }

    fn image_extraction_config() -> ExtractionConfig {
        ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    /// A media member is read no further than its declared uncompressed size: a member declaring
    /// 64 bytes never yields a larger image buffer.
    #[tokio::test]
    async fn test_docx_image_read_is_bounded_by_declared_member_size() {
        const FORGED_SIZE: u32 = 64;
        let payload = "A".repeat(2 * 1024 * 1024);
        let data = forge_declared_media_size(build_docx_with_media(&payload), FORGED_SIZE);

        let extractor = DocxExtractor::new();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &image_extraction_config(),
            )
            .await
            .expect("a forged declared size must be contained, not turned into an extraction failure");

        let oversized: Vec<usize> = internal_doc
            .images
            .iter()
            .map(|image| image.data.len())
            .filter(|len| *len > FORGED_SIZE as usize)
            .collect();
        assert!(
            oversized.is_empty(),
            "a member declaring {} bytes must not yield a larger buffer, got lengths {:?}",
            FORGED_SIZE,
            oversized
        );
    }

    /// Positive control for the bound above: a bound that dropped every image would also pass a
    /// test that only checks "nothing oversized". An honestly-declared member must still be
    /// read back in full, byte for byte.
    #[tokio::test]
    async fn test_docx_image_with_honest_declared_size_is_read_in_full() {
        let payload = "PNGPAYLOAD".repeat(64);
        let data = build_docx_with_media(&payload);

        let extractor = DocxExtractor::new();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &image_extraction_config(),
            )
            .await
            .expect("an ordinary media member must extract");

        assert_eq!(internal_doc.images.len(), 1, "the single drawing must yield one image");
        assert_eq!(
            internal_doc.images[0].data.as_ref(),
            payload.as_bytes(),
            "an honestly-declared media member must be read back in full"
        );
    }

    fn limits_with_member_cap(max_content_size: usize) -> crate::security::SecurityLimits {
        crate::security::SecurityLimits {
            max_content_size,
            max_compression_ratio: 10_000,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn test_docx_image_over_max_content_size_is_skipped_with_a_warning() {
        let payload = "A".repeat(4096);
        let data = build_docx_with_media(&payload);
        let config = ExtractionConfig {
            security_limits: Some(limits_with_member_cap(payload.len() - 1)),
            ..image_extraction_config()
        };

        let internal_doc = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("an oversized image must not fail the extraction");

        assert_eq!(internal_doc.images.len(), 1);
        assert!(internal_doc.images[0].data.is_empty());
        let warnings: Vec<(&str, &str)> = internal_doc
            .processing_warnings
            .iter()
            .map(|warning| (warning.source.as_ref(), warning.message.as_ref()))
            .collect();
        assert_eq!(
            warnings,
            vec![(
                "docx",
                "word/media/bomb.png is larger than the configured max_content_size; the image was not read"
            )]
        );
    }

    #[tokio::test]
    async fn test_docx_document_part_over_max_content_size_is_a_security_error() {
        use crate::extraction::package::test_support::{pad_member, tight_limits};

        let data = build_test_docx_with_files(FORGED_MEDIA_DOCUMENT_XML, &[]);
        let config = ExtractionConfig {
            security_limits: Some(tight_limits()),
            ..Default::default()
        };
        let mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        let extractor = DocxExtractor::new();

        extractor
            .extract_content(&data, mime, &config)
            .await
            .expect("the unpadded package is within the limit");
        let result = extractor
            .extract_content(&pad_member(&data, "word/document.xml"), mime, &config)
            .await;

        match result {
            Err(error @ crate::error::XbergError::Security { .. }) => assert!(
                error
                    .to_string()
                    .contains("Content too large: 65537 bytes (max: 65536 bytes)"),
                "unexpected message: {error}"
            ),
            other => panic!("expected a security error, got {:?}", other.map(|_| ())),
        }
    }

    #[tokio::test]
    async fn test_docx_properties_part_over_max_content_size_is_a_security_error() {
        let properties = " ".repeat(4097);
        let data = build_test_docx_with_files(FORGED_MEDIA_DOCUMENT_XML, &[("docProps/core.xml", &properties)]);
        let config = ExtractionConfig {
            security_limits: Some(limits_with_member_cap(4096)),
            ..Default::default()
        };

        let result = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await;

        match result {
            Err(error @ crate::error::XbergError::Security { .. }) => assert!(
                error
                    .to_string()
                    .contains("Content too large: 4097 bytes (max: 4096 bytes)"),
                "unexpected message: {error}"
            ),
            other => panic!("expected a security error, got {:?}", other.map(|_| ())),
        }
    }

    /// REV-C6 regression for GH#1662: an OCR-only config (no `extract_images`, no
    /// captioning, no QR codes) must still read the real embedded-image bytes out of the
    /// container, not an empty buffer. Before the fix, `needs_image_data` did not count
    /// embedded-image OCR, so the `else` arm attached `Bytes::new()` with a format guessed
    /// from the file extension, and OCR then ran on zero bytes and reported "Could not
    /// determine image format".
    #[tokio::test]
    async fn test_docx_ocr_only_config_reads_real_embedded_image_bytes() {
        let payload = "PNGPAYLOAD".repeat(64);
        let data = build_docx_with_media(&payload);

        let config = ExtractionConfig {
            ocr: Some(crate::core::config::OcrConfig::default()),
            ..Default::default()
        };

        let extractor = DocxExtractor::new();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .expect("an ordinary media member must extract");

        assert_eq!(internal_doc.images.len(), 1, "the single drawing must yield one image");
        assert_eq!(
            internal_doc.images[0].data.as_ref(),
            payload.as_bytes(),
            "an OCR-only config must still read the real embedded-image bytes, not an empty buffer"
        );
    }

    /// Two drawings separated by two explicit page breaks, both referencing the same media part.
    const PAGED_IMAGES_DOCUMENT_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <w:body>
    <w:p><w:r>
      <w:drawing><wp:inline>
        <wp:extent cx="914400" cy="914400"/>
        <wp:docPr id="1" name="Picture 1" descr="First"/>
        <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
          <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
        </a:graphicData></a:graphic>
      </wp:inline></w:drawing>
    </w:r></w:p>
    <w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:p><w:r><w:br w:type="page"/></w:r></w:p>
    <w:p><w:r>
      <w:drawing><wp:inline>
        <wp:extent cx="914400" cy="914400"/>
        <wp:docPr id="2" name="Picture 2" descr="Second"/>
        <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">
          <pic:pic><pic:blipFill><a:blip r:embed="rId5"/></pic:blipFill></pic:pic>
        </a:graphicData></a:graphic>
      </wp:inline></w:drawing>
    </w:r></w:p>
  </w:body>
</w:document>"#;

    /// GH#1546: every DOCX image reported `page_number == Some(1)`. The page was resolved by
    /// searching the rendered text for `![](image_N)`, but `to_markdown` writes the same literal
    /// `![alt](image)` target for every drawing, so that key never matched and each image fell
    /// through to the page-1 default.
    ///
    /// Asserting the exact pair is deliberate: a check that the two page numbers merely *differ*
    /// would also pass on `[2, 5]`, and one that they are "not all 1" would pass on `[1, 2]`.
    ///
    /// Neutralisation that must break this test: resolve `page_number` by searching `text` for a
    /// per-image placeholder again instead of consulting `Document::drawing_page_numbers()`.
    #[tokio::test]
    async fn test_docx_image_page_numbers_follow_explicit_page_breaks() {
        let data = build_test_docx_with_files(
            PAGED_IMAGES_DOCUMENT_XML,
            &[
                ("word/_rels/document.xml.rels", FORGED_MEDIA_RELS_XML),
                ("word/media/bomb.png", "PNGPAYLOAD"),
            ],
        );

        let extractor = DocxExtractor::new();
        let internal_doc = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &image_extraction_config(),
            )
            .await
            .expect("a two-image document must extract");
        let result = crate::extraction::derive::derive_extraction_result(
            internal_doc,
            true,
            crate::core::config::OutputFormat::Plain,
        );

        let images = &result.images;
        let page_numbers: Vec<Option<u32>> = images.iter().map(|image| image.page_number).collect();
        assert_eq!(
            page_numbers,
            vec![Some(1), Some(3)],
            "the first drawing sits on page 1 and the second after two page breaks on page 3, got {page_numbers:?}"
        );
    }

    /// The DOCX container check once covered per-file and total *declared* uncompressed size,
    /// but never a compression ratio -- unlike every other OOXML/ODF container (XLSX, PPTX,
    /// ODT, ODP, HWPX, EPUB, iWork), which routes its ratio check through
    /// `ZipBombValidator`. A member well under both size limits can still be a compression
    /// bomb by ratio: this part is 32 MiB of a single repeated byte -- under the 100 MB
    /// per-file / 500 MB total ceilings, and the smallest member the ratio cap applies to
    /// (GH#3416) -- but compresses to a few tens of kilobytes, comfortably past the default
    /// 100:1 `max_compression_ratio`. Against the unfixed code
    /// this document extracts successfully (the ratio is never examined); against the fixed
    /// code `ZipBombValidator::validate` rejects it before `word/document.xml` is even read.
    #[tokio::test]
    async fn test_docx_extract_content_rejects_high_compression_ratio_member() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body>
</w:document>"#;
        let bomb_content = "A".repeat(32 * 1024 * 1024);
        let data = build_test_docx_with_files(document_xml, &[("word/bomb.xml", &bomb_content)]);

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await;

        assert!(
            result.is_err(),
            "a member whose compression ratio exceeds max_compression_ratio must be rejected"
        );
        let err_msg = result.unwrap_err().to_string().to_lowercase();
        assert!(
            err_msg.contains("bomb") || err_msg.contains("ratio"),
            "error should mention the compression-ratio rejection, got: {}",
            err_msg
        );
    }

    /// Positive control for the ratio check above: a validator that rejects everything would
    /// also pass a test that only checks `is_err()`, so this proves an ordinary DOCX -- built
    /// the same way, with the default (deflate) compression that yields an unremarkable ratio
    /// for short XML text -- still extracts, and still extracts the *same* text, unaffected by
    /// the new check.
    #[tokio::test]
    async fn test_docx_extract_content_succeeds_for_ordinary_compression_ratio() {
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello, ordinary ratio.</w:t></w:r></w:p></w:body>
</w:document>"#;
        let data = build_test_docx(document_xml);

        let internal_doc = extract_docx_internal_document(&data).await;

        assert!(
            internal_doc
                .elements
                .iter()
                .any(|e| e.text.contains("Hello, ordinary ratio.")),
            "an ordinary DOCX with a normal compression ratio must extract its text unchanged: {:?}",
            internal_doc.elements
        );
    }

    /// With no `security_limits` override the container must still enforce the default
    /// `SecurityLimits::max_files_in_archive`: "unset" means the default ceiling, not "no
    /// ceiling". One entry past that default must be rejected.
    #[tokio::test]
    async fn test_docx_extract_content_rejects_archive_over_default_entry_limit() {
        let default_limit = crate::security::SecurityLimits::default().max_files_in_archive;
        let document_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body>
</w:document>"#;
        // The builder adds its own fixed parts, so this alone already exceeds the ceiling.
        let extra_files: Vec<(String, String)> = (0..=default_limit)
            .map(|i| (format!("word/extra_{}.xml", i), "<x/>".to_string()))
            .collect();
        let extra_refs: Vec<(&str, &str)> = extra_files.iter().map(|(p, x)| (p.as_str(), x.as_str())).collect();
        let data = build_test_docx_with_files(document_xml, &extra_refs);

        let extractor = DocxExtractor::new();
        let config = ExtractionConfig::default();
        assert!(
            config.security_limits.is_none(),
            "this test must exercise the unset fallback, not an explicit limit"
        );

        let result = extractor
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await;

        assert!(
            result.is_err(),
            "an archive over the default max_files_in_archive must be rejected when no limit is configured"
        );
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains(&default_limit.to_string()),
            "error should mention the default limit ({default_limit}), got: {err_msg}"
        );
    }

    #[tokio::test]
    async fn should_trim_inline_and_display_equations() {
        let (elements, result) = extract_math_docx(
            r#"<w:p><w:r><w:t xml:space="preserve">Angle </w:t></w:r><m:oMath><m:r><m:t>&#x3B1;</m:t></m:r></m:oMath>
            <w:r><w:t xml:space="preserve"> and </w:t></w:r><m:oMath><m:r><m:t xml:space="preserve"> </m:t></m:r></m:oMath>
            <w:r><w:t>end</w:t></w:r></w:p>
            <w:p><m:oMathPara><m:oMath><m:r><m:t>&#x3B2;</m:t></m:r></m:oMath><m:oMath><m:r><m:t>&#x3B3;</m:t></m:r></m:oMath></m:oMathPara></w:p>"#,
        )
        .await;
        assert_eq!(
            math_blocks(&elements),
            [
                ("paragraph", "Angle $\\alpha$ and end"),
                ("formula", "\\beta \\\\ \\gamma")
            ]
        );
        assert_eq!(formula_latex(&result), ["\\alpha", "\\beta \\\\ \\gamma"]);
    }

    fn docx_plain_text(body: &str) -> String {
        let document_xml = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>{body}</w:body></w:document>"#
        );
        let limits = crate::security::SecurityLimits::default();
        let mut budget = SecurityBudget::from_limits(&limits);
        crate::extraction::docx::parser::parse_document(&build_test_docx(&document_xml), &mut budget, &limits)
            .unwrap()
            .to_plain_text()
    }

    #[test]
    fn should_keep_trimmed_equations_apart_from_following_letters_in_plain_text() {
        let alpha = "<m:oMath><m:r><m:t>&#x3B1;</m:t></m:r></m:oMath>";
        let x = "<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>";
        let display = "<m:oMathPara><m:oMath><m:r><m:t>&#x3B1;</m:t></m:r></m:oMath></m:oMathPara>";
        let text = |t: &str| format!(r#"<w:r><w:t xml:space="preserve">{t}</w:t></w:r>"#);
        let paragraphs = [
            format!("{alpha}{}", text("b")),
            format!("{alpha}{}", text("2")),
            format!("{alpha}{}", text(" c")),
            format!("{alpha}{}", text(".")),
            format!("{alpha}{x}"),
            format!("{x}{}", text("d")),
            format!("{display}{}", text("then")),
        ];
        let body: String = paragraphs.iter().map(|p| format!("<w:p>{p}</w:p>")).collect();
        let plain = docx_plain_text(&body);
        let lines: Vec<&str> = plain.lines().filter(|line| !line.is_empty()).collect();
        assert_eq!(
            lines,
            [
                "\\alpha b",
                "\\alpha2",
                "\\alpha c",
                "\\alpha.",
                "\\alpha x",
                "xd",
                "\\alpha then"
            ]
        );
    }

    /// A Plain page is its part of the Plain content, so the math delimiters keep the equation apart
    /// from the next letter there too.
    #[tokio::test]
    async fn should_keep_an_equation_apart_from_a_following_letter_in_plain_page_content() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body><w:p>
            <w:r><w:t xml:space="preserve">Let </w:t></w:r><m:oMath><m:r><m:t>&#x3B1;</m:t></m:r></m:oMath>
            <w:r><w:t>b hold.</w:t></w:r></w:p></w:body></w:document>"#;
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Plain,
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let result = crate::core::extractor::extract_bytes(
            &build_test_docx(xml),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            &config,
        )
        .await
        .unwrap();
        let pages = result.pages;
        assert!(
            pages[0].content.contains("Let $\\alpha$b hold."),
            "{:?}",
            pages[0].content
        );
        assert!(result.content.contains(&pages[0].content), "{:?}", result.content);
    }

    /// A drawn shape has no picture data, but its description is text the author wrote: every
    /// format writes it in its place, and a Plain page keeps it. A description of punctuation only
    /// holds no text and stays out.
    #[tokio::test]
    async fn should_write_the_description_of_a_drawn_shape_in_its_place() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
            xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:body>
            <w:p><w:r><w:t>Before the chart.</w:t></w:r></w:p>
            <w:p><w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="457200"/>
            <wp:docPr id="3" name="Flowchart 3" descr="Flow from intake to review"/>
            <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
            <wps:wsp><wps:spPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
            <w:p><w:r><w:drawing><wp:inline><wp:extent cx="914400" cy="457200"/>
            <wp:docPr id="4" name="Line 4" descr="&quot;&quot;"/>
            <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
            <wps:wsp><wps:spPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>
            <w:p><w:r><w:t>After the chart.</w:t></w:r></w:p></w:body></w:document>"#;
        use crate::core::config::OutputFormat as F;
        for format in [F::Plain, F::Markdown, F::Djot, F::Html] {
            let config = ExtractionConfig {
                output_format: format.clone(),
                pages: Some(crate::core::config::PageConfig {
                    extract_pages: true,
                    ..Default::default()
                }),
                use_cache: false,
                ..Default::default()
            };
            let result = crate::core::extractor::extract_bytes(
                &build_test_docx(xml),
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
            let content = &result.content;
            let at = |text: &str| content.find(text).unwrap_or_else(|| panic!("{format:?}: {content:?}"));
            assert!(
                at("Before the chart.") < at("Flow from intake to review")
                    && at("Flow from intake to review") < at("After the chart."),
                "{format:?}: {content:?}"
            );
            assert!(!content.contains("Flowchart 3"), "{format:?}: {content:?}");
            assert!(
                !content.contains("\"\"") && !content.contains("&quot;&quot;"),
                "a description of punctuation only holds no text: {format:?}: {content:?}"
            );
            if matches!(format, F::Plain) {
                let pages = result.pages;
                assert!(pages[0].content.contains("Flow from intake to review"), "{pages:?}");
            }
        }
    }

    #[tokio::test]
    async fn should_write_no_placeholder_for_a_picture_with_an_empty_description() {
        let xml = FORGED_MEDIA_DOCUMENT_XML
            .replace(r#"descr="Bomb""#, r#"descr="""#)
            .replace(
                "<w:body>",
                "<w:body><w:p><w:r><w:t>Before the picture.</w:t></w:r></w:p>",
            );
        let data = build_test_docx_with_files(
            &xml,
            &[
                ("word/_rels/document.xml.rels", FORGED_MEDIA_RELS_XML),
                ("word/media/bomb.png", "PNGPAYLOAD"),
            ],
        );
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let plain = crate::rendering::render_plain(&internal);
        assert!(plain.contains("Before the picture."), "{plain:?}");
        assert!(
            !plain.contains("Picture 1") && !plain.contains("[Image"),
            "an empty description is no description: {plain:?}"
        );
    }

    #[tokio::test]
    async fn should_keep_issue_2123_inline_math_in_its_docx_sentence() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body><w:p>
            <w:r><w:t>Équation </w:t></w:r><m:oMath><m:r><m:t>α</m:t></m:r></m:oMath>
            <w:r><w:t> holds.</w:t></w:r></w:p></w:body></w:document>"#;
        let data = build_test_docx(xml);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let paragraphs: Vec<_> = internal
            .elements
            .iter()
            .filter(|element| element.kind == crate::types::internal::ElementKind::Paragraph)
            .collect();
        assert_eq!(paragraphs.len(), 1);
        assert_eq!(paragraphs[0].text, "Équation $\\alpha$ holds.");
        let annotation = paragraphs[0]
            .annotations
            .iter()
            .find(|annotation| {
                matches!(&annotation.kind,
            crate::types::AnnotationKind::Custom { name, .. } if name == "xberg.math")
            })
            .unwrap();
        assert_eq!(
            &paragraphs[0].text[annotation.start as usize..annotation.end as usize],
            "$\\alpha$"
        );
        assert_eq!(annotation.start as usize, "Équation ".len());
        let result = crate::extraction::derive::derive_extraction_result(
            internal,
            true,
            crate::core::config::OutputFormat::Markdown,
        );
        assert_eq!(result.content.trim(), "Équation $\\alpha$ holds.");
        assert_eq!(result.formulas.len(), 1);
        assert_eq!(result.formulas[0].latex.trim(), "\\alpha");
        assert_issue_2123_public_math_payload(&result);
    }

    fn assert_issue_2123_public_math_payload(result: &crate::types::extraction::ExtractedDocument) {
        let document = result.document.as_ref().expect("public document structure requested");
        assert_eq!(document.nodes.len(), 1);
        let node = &document.nodes[0];
        let text = node.content.text().expect("public paragraph text");
        assert_eq!(text, "Équation $\\alpha$ holds.");
        assert_eq!(node.annotations.len(), 1);
        let annotation = &node.annotations[0];
        assert_eq!(annotation.start as usize, "Équation ".len());
        assert_eq!(annotation.end as usize, "Équation $\\alpha$".len());
        assert_eq!(&text[annotation.start as usize..annotation.end as usize], "$\\alpha$");
        assert_eq!(
            annotation.kind,
            crate::types::AnnotationKind::Custom {
                name: "xberg.math".into(),
                value: Some("inline".into()),
            }
        );
        let payload = serde_json::to_value(result).expect("serialize actual public extraction");
        assert_eq!(
            payload["document"]["nodes"][0]["annotations"],
            serde_json::json!([{
                "start": "Équation ".len(), "end": "Équation $\\alpha$".len(),
                "kind": {"annotation_type":"custom", "name":"xberg.math", "value":"inline"},
            }])
        );
        let restored: crate::types::extraction::ExtractedDocument =
            serde_json::from_value(payload).expect("deserialize public binding payload");
        assert_eq!(restored.document.as_ref(), Some(document));
    }

    #[test]
    fn should_keep_issue_2123_adjacent_inline_math_separate_from_display_math() {
        use crate::extraction::docx::parser::Run;
        let runs = vec![
            Run::new("π ".into()),
            Run {
                math_latex: Some(("x".into(), false)),
                ..Default::default()
            },
            Run {
                math_latex: Some(("y".into(), false)),
                ..Default::default()
            },
            Run::new(" tail".into()),
            Run {
                math_latex: Some(("z".into(), true)),
                ..Default::default()
            },
        ];
        let (text, annotations, display) = collect_run_annotations(&runs);
        assert_eq!(text, "π $x$$y$ tail");
        assert_eq!(display, ["z"]);
        assert_eq!(annotations.len(), 2);
        let spans: Vec<_> = annotations
            .iter()
            .map(|annotation| &text[annotation.start as usize..annotation.end as usize])
            .collect();
        assert_eq!(spans, ["$x$", "$y$"]);
    }

    async fn extract_math_docx(
        body: &str,
    ) -> (
        Vec<crate::types::internal::InternalElement>,
        crate::types::extraction::ExtractedDocument,
    ) {
        let document_xml = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>{body}</w:body></w:document>"#
        );
        let internal = extract_docx_internal_document(&build_test_docx(&document_xml)).await;
        let elements = internal.elements.clone();
        let result = crate::extraction::derive::derive_extraction_result(
            internal,
            true,
            crate::core::config::OutputFormat::Markdown,
        );
        (elements, result)
    }

    #[tokio::test]
    async fn should_render_genuine_table_cell_math_without_escaping_gh2256() {
        let body = r#"<w:tbl><w:tr>
            <w:tc><w:p><w:r><w:t>Angle</w:t></w:r></w:p></w:tc>
            <w:tc><w:p><m:oMath><m:r><m:t>α</m:t></m:r></m:oMath></w:p></w:tc>
            </w:tr></w:tbl>"#;
        let (_, result) = extract_math_docx(body).await;
        assert_eq!(result.tables.len(), 1);
        let table = &result.tables[0];
        assert_eq!(table.cells[0][0], "Angle");
        assert_eq!(table.cells[0][1].trim(), "$\\alpha$");
        assert!(result.content.contains("\\alpha"), "{}", result.content);
        assert!(!result.content.contains("\\\\alpha"), "{}", result.content);
        assert_eq!(
            crate::table_to_markdown(table).trim(),
            result.formatted_content.as_deref().unwrap().trim()
        );
        assert!(!serde_json::to_string(&result).unwrap().contains("xberg:internal:"));
    }

    #[tokio::test]
    async fn should_keep_cell_math_and_literal_dollars_distinct_gh2256() {
        let body = r#"<w:tbl><w:tr><w:tc><w:p>
            <w:r><w:t xml:space="preserve">Équation $cash$ </w:t></w:r>
            <m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>
            <w:r><w:t xml:space="preserve"> then </w:t></w:r>
            <m:oMath><m:r><m:t>y</m:t></m:r></m:oMath>
            </w:p><w:p><m:oMathPara><m:oMath><m:r><m:t>z</m:t></m:r></m:oMath></m:oMathPara>
            </w:p></w:tc></w:tr></w:tbl>"#;
        let (elements, result) = extract_math_docx(body).await;
        let table = elements
            .iter()
            .find(|element| matches!(element.kind, crate::types::internal::ElementKind::Table { .. }))
            .unwrap();
        let annotations = crate::rendering::table_math::table_annotations(&result.tables[0]);
        let spans = &annotations[&(0, 0)];
        assert_eq!(spans.len(), 3);
        let cell = &result.tables[0].cells[0][0];
        let math: Vec<_> = spans
            .iter()
            .map(|span| &cell[span.start as usize..span.end as usize])
            .collect();
        assert_eq!(math, ["$x$", "$y$", "$$z$$"]);
        assert_eq!(
            spans.iter().map(|span| span.kind.math_display()).collect::<Vec<_>>(),
            [Some(false), Some(false), Some(true)]
        );
        assert!(cell.starts_with("Équation $cash$ "));
        assert!(table.public_attributes().is_none());
    }

    #[tokio::test]
    async fn should_record_merged_cell_math_only_at_its_origin_gh2256() {
        let body = r#"<w:tbl><w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge w:val="restart"/></w:tcPr>
            <w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p></w:tc></w:tr>
            <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/><w:vMerge/></w:tcPr><w:p/></w:tc></w:tr></w:tbl>"#;
        let (_, result) = extract_math_docx(body).await;
        assert_eq!(
            result.tables[0].cells,
            [
                vec!["$x$".to_string(), String::new()],
                vec![String::new(), String::new()]
            ]
        );
        let annotations = crate::rendering::table_math::table_annotations(&result.tables[0]);
        assert_eq!(annotations.len(), 1);
        assert_eq!(annotations[&(0, 0)].len(), 1);
    }

    #[tokio::test]
    async fn should_publish_the_same_math_in_page_table_markdown_gh2256() {
        let xml = r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>
            <w:tbl><w:tr><w:tc><w:p><m:oMath><m:r><m:t>α</m:t></m:r></m:oMath>
            </w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#;
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            pages: Some(crate::core::config::PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            use_cache: false,
            ..Default::default()
        };
        let result = crate::core::extractor::extract_bytes(
            &build_test_docx(xml),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            &config,
        )
        .await
        .unwrap();
        let pages = &result.pages;
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].tables.len(), 1);
        assert_eq!(
            crate::table_to_markdown(&pages[0].tables[0]),
            crate::table_to_markdown(&result.tables[0])
        );
        assert!(!crate::table_to_markdown(&pages[0].tables[0]).contains("\\\\alpha"));
    }

    fn math_blocks(elements: &[crate::types::internal::InternalElement]) -> Vec<(&'static str, &str)> {
        use crate::types::internal::ElementKind;
        elements
            .iter()
            .filter_map(|element| {
                let kind = match element.kind {
                    ElementKind::Heading { .. } => "heading",
                    ElementKind::Paragraph => "paragraph",
                    ElementKind::ListItem { .. } => "list_item",
                    ElementKind::Formula => "formula",
                    ElementKind::QuoteStart => "quote_start",
                    ElementKind::QuoteEnd => "quote_end",
                    _ => return None,
                };
                Some((kind, element.text.as_str()))
            })
            .collect()
    }

    fn formula_latex(result: &crate::types::extraction::ExtractedDocument) -> Vec<&str> {
        let mut latex: Vec<&str> = result.formulas.iter().map(|formula| formula.latex.as_str()).collect();
        latex.sort_unstable();
        latex
    }

    const DISPLAY_X: &str = "<m:oMathPara><m:oMath><m:r><m:t>x=1</m:t></m:r></m:oMath></m:oMathPara>";
    const DISPLAY_Y: &str = "<m:oMathPara><m:oMath><m:r><m:t>y=2</m:t></m:r></m:oMath></m:oMathPara>";

    #[tokio::test]
    async fn should_emit_display_math_in_a_heading_after_the_heading() {
        for level in ["1", "2", "3"] {
            let body = format!(
                r#"<w:p><w:pPr><w:pStyle w:val="Heading{level}"/></w:pPr>
                <w:r><w:t xml:space="preserve">Area </w:t></w:r><m:oMath><m:r><m:t>A</m:t></m:r></m:oMath>
                {DISPLAY_X}{DISPLAY_Y}</w:p>"#
            );
            let (elements, result) = extract_math_docx(&body).await;
            assert_eq!(
                math_blocks(&elements),
                [("heading", "Area $A$"), ("formula", "x=1"), ("formula", "y=2")],
                "Heading{level}"
            );
            assert_eq!(formula_latex(&result), ["A", "x=1", "y=2"], "Heading{level}");
        }
    }

    #[tokio::test]
    async fn should_emit_a_heading_holding_only_display_math_as_a_formula() {
        let space = r#"<w:r><w:t xml:space="preserve"> </w:t></w:r>"#;
        for blank in ["", space, "<w:r><w:tab/></w:r>"] {
            let body = format!(
                r#"<w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr>{blank}{DISPLAY_X}</w:p>
                <w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>{blank}{DISPLAY_Y}</w:p>"#
            );
            let (elements, result) = extract_math_docx(&body).await;
            assert_eq!(
                math_blocks(&elements),
                [
                    ("formula", "x=1"),
                    ("quote_start", ""),
                    ("formula", "y=2"),
                    ("quote_end", "")
                ],
                "{blank}"
            );
            assert_eq!(formula_latex(&result), ["x=1", "y=2"], "{blank}");
        }
    }

    #[tokio::test]
    async fn should_skip_a_blank_plain_paragraph_next_to_display_math() {
        let space = r#"<w:r><w:t xml:space="preserve"> </w:t></w:r>"#;
        for blank in [space, "<w:r><w:tab/></w:r>"] {
            let body = format!(
                r#"<w:p>{blank}{DISPLAY_X}</w:p>
                <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr>{blank}{DISPLAY_Y}</w:p>"#
            );
            let (elements, result) = extract_math_docx(&body).await;
            assert_eq!(
                math_blocks(&elements),
                [("formula", "x=1"), ("formula", "y=2")],
                "{blank}"
            );
            assert_eq!(formula_latex(&result), ["x=1", "y=2"], "{blank}");
        }
    }

    /// Renderers attach a note reference to the block it follows, so a heading's equations come after its refs.
    #[tokio::test]
    async fn should_keep_a_heading_note_reference_on_the_heading_before_its_display_math() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Area</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r>{DISPLAY_X}</w:p>
</w:body></w:document>"#
        );
        let data = build_test_docx_with_parts(&document_xml, None, Some(NOTE_A_B_FOOTNOTES), None, None, None, None);
        let internal = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let kinds: Vec<&str> = internal
            .elements
            .iter()
            .map(|element| element.kind.discriminant())
            .filter(|kind| ["heading", "footnote_ref", "formula"].contains(kind))
            .collect();
        assert_eq!(kinds, ["heading", "footnote_ref", "formula"]);
        let result = crate::extraction::derive::derive_extraction_result(
            internal,
            true,
            crate::core::config::OutputFormat::Markdown,
        );
        let markdown = result.formatted_content.as_deref().unwrap_or(&result.content);
        assert!(markdown.starts_with("# Area[^1]\n\n$$\nx=1\n$$"), "{markdown:?}");
    }

    #[tokio::test]
    async fn should_keep_display_math_inside_its_quote() {
        let body = format!(
            r#"<w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr><w:r><w:t>As said</w:t></w:r>{DISPLAY_X}</w:p>
            <w:p><w:pPr><w:pStyle w:val="Quote"/></w:pPr>{DISPLAY_Y}</w:p>"#
        );
        let (elements, result) = extract_math_docx(&body).await;
        assert_eq!(
            math_blocks(&elements),
            [
                ("quote_start", ""),
                ("formula", "x=1"),
                ("paragraph", "As said"),
                ("quote_end", ""),
                ("quote_start", ""),
                ("formula", "y=2"),
                ("quote_end", ""),
            ]
        );
        assert_eq!(formula_latex(&result), ["x=1", "y=2"]);
        let markdown = result.formatted_content.as_deref().unwrap_or(&result.content);
        assert!(markdown.contains("> $$y=2$$"), "{markdown}");
    }

    #[tokio::test]
    async fn should_list_every_equation_whatever_the_paragraph_style() {
        let mut body = String::new();
        let styles = [
            r#"<w:pStyle w:val="Heading1"/>"#,
            r#"<w:pStyle w:val="Heading4"/>"#,
            r#"<w:pStyle w:val="Quote"/>"#,
            r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr>"#,
            "",
        ];
        let mut expected = Vec::new();
        for (index, style) in styles.iter().enumerate() {
            for with_text in [false, true] {
                let text = if with_text { "<w:r><w:t>Words</w:t></w:r>" } else { "" };
                let (display, inline) = (format!("d{index}{with_text}"), format!("i{index}{with_text}"));
                body.push_str(&format!(
                    r#"<w:p><w:pPr>{style}</w:pPr>{text}<m:oMath><m:r><m:t>{inline}</m:t></m:r></m:oMath>
                    <m:oMathPara><m:oMath><m:r><m:t>{display}</m:t></m:r></m:oMath></m:oMathPara></w:p>"#
                ));
                expected.push(display);
                expected.push(inline);
            }
        }
        let (elements, result) = extract_math_docx(&body).await;
        expected.sort_unstable();
        assert_eq!(formula_latex(&result), expected);
        for element in &elements {
            assert!(
                !element.text.contains("$$"),
                "display math left in text: {:?}",
                element.text
            );
            for annotation in &element.annotations {
                if annotation.kind.math_display().is_some() {
                    let span = element.text.get(annotation.start as usize..annotation.end as usize);
                    assert!(
                        span.is_some_and(|span| span.len() > 2 && span.starts_with('$') && span.ends_with('$')),
                        "math annotation off its span in {:?}",
                        element.text
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn should_resolve_bookmarks_on_paragraphs_holding_only_display_math() {
        let body = format!(
            r#"<w:sdt><w:sdtPr><w:docPartObj><w:docPartGallery w:val="Table of Contents"/></w:docPartObj></w:sdtPr>
            <w:sdtContent><w:p><w:hyperlink w:anchor="_Toc1"><w:r><w:t>Equation</w:t></w:r></w:hyperlink></w:p></w:sdtContent></w:sdt>
            <w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:bookmarkStart w:id="1" w:name="_Toc1"/>{DISPLAY_X}<w:bookmarkEnd w:id="1"/></w:p>
            <w:p><w:bookmarkStart w:id="2" w:name="eq2"/>{DISPLAY_Y}<w:bookmarkEnd w:id="2"/></w:p>
            <w:p><w:hyperlink w:anchor="eq2"><w:r><w:t>see</w:t></w:r></w:hyperlink></w:p>"#
        );
        let document_xml = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body>{body}</w:body></w:document>"#
        );
        let internal = extract_docx_internal_document(&build_test_docx(&document_xml)).await;
        let targets: Vec<(crate::types::internal::RelationshipKind, &str)> = internal
            .relationships
            .iter()
            .map(|relationship| {
                let crate::types::internal::RelationshipTarget::Index(target) = relationship.target else {
                    panic!("unresolved link: {:?}", relationship.target);
                };
                let element = &internal.elements[target as usize];
                assert_eq!(element.kind, crate::types::internal::ElementKind::Formula);
                (relationship.kind, element.text.as_str())
            })
            .collect();
        assert_eq!(
            targets,
            [
                (crate::types::internal::RelationshipKind::TocEntry, "x=1"),
                (crate::types::internal::RelationshipKind::InternalLink, "y=2"),
            ]
        );
    }

    async fn render_docx_notes(
        document_xml: &str,
        footnotes_xml: Option<&str>,
        endnotes_xml: Option<&str>,
        output_format: crate::core::config::OutputFormat,
    ) -> String {
        let data = build_test_docx_with_parts(document_xml, None, footnotes_xml, endnotes_xml, None, None, None);
        let config = ExtractionConfig {
            output_format: output_format.clone(),
            ..Default::default()
        };
        let result = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &config,
            )
            .await
            .unwrap();
        let result = crate::extraction::derive::derive_extraction_result(result, true, output_format);
        result.formatted_content.unwrap_or(result.content)
    }

    const NOTES_DOCUMENT_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

    /// A LibreOffice document numbers its first footnote `w:id="2"` (0 and 1 are separators).
    /// The marker written for the reference must be the number of its definition, once.
    #[tokio::test]
    async fn should_write_each_footnote_reference_once_numbered_like_its_definition() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>First claim</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r><w:r><w:t xml:space="preserve"> and second claim</w:t></w:r><w:r><w:footnoteReference w:id="3"/></w:r><w:r><w:t>.</w:t></w:r></w:p>
<w:p><w:r><w:t>Next paragraph.</w:t></w:r></w:p>
</w:body></w:document>"#
        );
        let footnotes_xml = format!(
            r#"<w:footnotes xmlns:w="{NOTES_DOCUMENT_NS}">
<w:footnote w:id="0" w:type="separator"><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="1" w:type="continuationSeparator"><w:p><w:r><w:t>continuation</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="2"><w:p><w:r><w:t>Note A.</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="3"><w:p><w:r><w:t>Note B.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#
        );
        use crate::core::config::OutputFormat as F;
        for format in [F::Markdown, F::Plain, F::Djot] {
            let out = render_docx_notes(&document_xml, Some(&footnotes_xml), None, format.clone()).await;
            assert!(
                out.starts_with("First claim and second claim.[^1][^2]\n\nNext paragraph."),
                "{format:?}: {out:?}"
            );
            assert_eq!(out.matches("[^1]").count(), 2, "{format:?}: {out:?}");
            assert_eq!(out.matches("[^2]").count(), 2, "{format:?}: {out:?}");
            assert!(!out.contains("[^3]"), "{format:?}: {out:?}");
        }

        let html = render_docx_notes(&document_xml, Some(&footnotes_xml), None, F::Html).await;
        assert_eq!(html.matches("data-footnote-ref>").count(), 2, "{html:?}");
        assert!(html.contains("<p>First claim and second claim.<sup"), "{html:?}");
    }

    /// The result of a field in the instruction of another is not shown, nor is a reference in it.
    #[tokio::test]
    async fn should_not_count_a_note_reference_in_a_field_instruction() {
        let paragraph = r#"<w:p><w:r><w:t>Rate: </w:t><w:fldChar w:fldCharType="begin"/><w:instrText>IF</w:instrText>
<w:fldChar w:fldCharType="begin"/><w:instrText>REF x</w:instrText><w:fldChar w:fldCharType="separate"/></w:r>
<w:r><w:t>1500</w:t><w:footnoteReference w:id="2"/></w:r><w:r><w:fldChar w:fldCharType="end"/>
<w:fldChar w:fldCharType="separate"/><w:t>high</w:t><w:footnoteReference w:id="3"/><w:fldChar w:fldCharType="end"/></w:r></w:p>"#;
        let footnotes_xml = format!(
            r#"<w:footnotes xmlns:w="{NOTES_DOCUMENT_NS}">
<w:footnote w:id="2"><w:p><w:r><w:t>Hidden.</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="3"><w:p><w:r><w:t>Visible.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#
        );
        for body in [
            paragraph.to_string(),
            format!("<w:tbl><w:tr><w:tc>{paragraph}</w:tc></w:tr></w:tbl>"),
        ] {
            let document_xml =
                format!(r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>{body}</w:body></w:document>"#);
            let data = build_test_docx_with_parts(&document_xml, None, Some(&footnotes_xml), None, None, None, None);
            let internal = DocxExtractor::new()
                .extract_content(
                    &data,
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                    &ExtractionConfig::default(),
                )
                .await
                .unwrap();
            let references: Vec<_> = internal
                .elements
                .iter()
                .filter(|element| element.kind == crate::types::internal::ElementKind::FootnoteRef)
                .filter_map(|element| element.anchor.as_deref())
                .collect();
            assert_eq!(references, ["fn3"], "{body}");
            let plain = crate::rendering::render_plain(&internal);
            assert!(plain.contains("[^1]: Visible."), "{plain}");
            assert!(!plain.contains("1500"), "{plain}");
        }
    }

    /// Word numbers footnotes and endnotes separately, so footnote 1 and endnote 1 share an id.
    /// The renderers number them in one sequence, and the markers follow that sequence.
    #[tokio::test]
    async fn should_not_link_an_endnote_marker_to_the_footnote_with_the_same_word_id() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:t xml:space="preserve"> text</w:t></w:r><w:r><w:endnoteReference w:id="1"/></w:r><w:r><w:t>.</w:t></w:r></w:p>
</w:body></w:document>"#
        );
        let footnotes_xml = format!(
            r#"<w:footnotes xmlns:w="{NOTES_DOCUMENT_NS}"><w:footnote w:id="1"><w:p><w:r><w:t>THE FOOTNOTE</w:t></w:r></w:p></w:footnote></w:footnotes>"#
        );
        let endnotes_xml = format!(
            r#"<w:endnotes xmlns:w="{NOTES_DOCUMENT_NS}"><w:endnote w:id="1"><w:p><w:r><w:t>THE ENDNOTE</w:t></w:r></w:p></w:endnote></w:endnotes>"#
        );
        let out = render_docx_notes(
            &document_xml,
            Some(&footnotes_xml),
            Some(&endnotes_xml),
            crate::core::config::OutputFormat::Djot,
        )
        .await;
        assert!(out.starts_with("Body text.[^1][^2]"), "{out:?}");
        assert!(out.contains("[^1]: THE FOOTNOTE"), "{out:?}");
        assert!(out.contains("[^2]: THE ENDNOTE"), "{out:?}");
    }

    const NOTE_A_B_FOOTNOTES: &str = r#"<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:footnote w:id="0" w:type="separator"><w:p><w:r><w:t>separator</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="1" w:type="continuationSeparator"><w:p><w:r><w:t>continuation</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="2"><w:p><w:r><w:t>Note A.</w:t></w:r></w:p></w:footnote>
<w:footnote w:id="3"><w:p><w:r><w:t>Note B.</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;

    /// A paragraph that holds only a note reference has no text of its own; its reference
    /// still has to be written, once, and its definition must not be left unreferenced.
    #[tokio::test]
    async fn should_keep_the_reference_of_a_paragraph_that_holds_only_a_note_reference() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>Before.</w:t></w:r></w:p>
<w:p><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
<w:p><w:r><w:t>After.</w:t></w:r></w:p>
</w:body></w:document>"#
        );
        use crate::core::config::OutputFormat as F;
        for format in [F::Markdown, F::Plain, F::Djot] {
            let out = render_docx_notes(&document_xml, Some(NOTE_A_B_FOOTNOTES), None, format.clone()).await;
            assert!(out.starts_with("Before.[^1]\n\nAfter."), "{format:?}: {out:?}");
            assert_eq!(out.matches("[^1]").count(), 2, "{format:?}: {out:?}");
            assert!(out.contains("Note A."), "{format:?}: {out:?}");
        }
    }

    /// A reference in a table cell is written after the table, numbered like its definition,
    /// and its source-id literal stays out of the cell.
    #[tokio::test]
    async fn should_write_a_table_cell_note_reference_after_the_table_numbered_like_its_note() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>Intro</w:t></w:r><w:r><w:footnoteReference w:id="3"/></w:r></w:p>
<w:tbl><w:tr>
<w:tc><w:p><w:r><w:t>cell</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:t>plain</w:t></w:r></w:p></w:tc>
</w:tr></w:tbl>
<w:p><w:r><w:t>Tail.</w:t></w:r></w:p>
</w:body></w:document>"#
        );
        use crate::core::config::OutputFormat as F;
        for format in [F::Markdown, F::Djot] {
            let out = render_docx_notes(&document_xml, Some(NOTE_A_B_FOOTNOTES), None, format.clone()).await;
            assert!(out.starts_with("Intro[^1]\n\n"), "{format:?}: {out:?}");
            assert!(
                out.contains("| cell | plain |"),
                "the cell must not carry the literal: {format:?}: {out:?}"
            );
            assert!(out.contains("[^2]\n\nTail."), "{format:?}: {out:?}");
            assert_eq!(out.matches("[^1]").count(), 2, "{format:?}: {out:?}");
            assert_eq!(out.matches("[^2]").count(), 2, "{format:?}: {out:?}");
            assert!(out.find("Note B.") < out.find("Note A."), "{format:?}: {out:?}");
        }
    }

    /// A Plain page is its part of the Plain content: its markers and definitions use the numbers
    /// the renderers use, and footnote 1 and endnote 1 stay apart.
    #[tokio::test]
    async fn should_number_page_content_notes_like_the_rendered_output() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="3"/></w:r><w:r><w:t xml:space="preserve"> text</w:t></w:r><w:r><w:endnoteReference w:id="1"/></w:r><w:r><w:t>.</w:t></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>cell</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p></w:tc></w:tr></w:tbl>
</w:body></w:document>"#
        );
        let endnotes_xml = format!(
            r#"<w:endnotes xmlns:w="{NOTES_DOCUMENT_NS}"><w:endnote w:id="1"><w:p><w:r><w:t>THE ENDNOTE</w:t></w:r></w:p></w:endnote></w:endnotes>"#
        );
        let data = build_test_docx_with_parts(
            &document_xml,
            None,
            Some(NOTE_A_B_FOOTNOTES),
            Some(&endnotes_xml),
            None,
            None,
            None,
        );
        let result = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
        let page = &result.pages[0].content;
        assert!(page.starts_with("Body text.[^1][^2]\n\ncell\n\n[^3]"), "{page:?}");
        assert!(page.contains("[^1]: Note B."), "{page:?}");
        assert!(page.contains("[^2]: THE ENDNOTE"), "{page:?}");
        assert!(page.contains("[^3]: Note A."), "{page:?}");
        assert!(result.content.contains(page.as_str()), "{:?}", result.content);
    }

    #[tokio::test]
    async fn should_keep_footnote_definitions_before_consecutive_trailing_page_breaks() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p>
<w:p><w:r><w:br w:type="page"/></w:r></w:p>
<w:p><w:r><w:br w:type="page"/></w:r></w:p>
<w:p><w:r><w:t xml:space="preserve">   </w:t></w:r></w:p>
</w:body></w:document>"#
        );
        let data = build_test_docx_with_parts(&document_xml, None, Some(NOTE_A_B_FOOTNOTES), None, None, None, None);
        let result = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
        let pages = result.pages;
        assert_eq!(pages.len(), 3);
        assert!(pages[0].content.starts_with("Body[^1]"), "{pages:?}");
        assert!(pages[0].content.contains("[^1]: Note A."), "{pages:?}");
        assert!(pages[1..].iter().all(|page| page.content.is_empty()), "{pages:?}");
        let boundaries = result.metadata.pages.unwrap().boundaries;
        assert_eq!(boundaries.len(), 1);
        let boundary = &boundaries[0];
        assert_eq!(boundary.page_number, 1);
        assert_eq!(result.content[boundary.byte_start..boundary.byte_end], pages[0].content);
    }

    async fn docx_page_content(document_xml: &str, footnotes_xml: &str, endnotes_xml: Option<&str>) -> String {
        let data = build_test_docx_with_parts(document_xml, None, Some(footnotes_xml), endnotes_xml, None, None, None);
        let result = DocxExtractor::new()
            .extract_content(
                &data,
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                &ExtractionConfig::default(),
            )
            .await
            .unwrap();
        let result =
            crate::extraction::derive::derive_extraction_result(result, true, crate::core::config::OutputFormat::Plain);
        result.pages[0].content.clone()
    }

    /// Footnote 1 and endnote 1 share a Word id; in page content they must not share a label.
    #[tokio::test]
    async fn should_keep_a_footnote_and_an_endnote_with_the_same_word_id_apart_in_page_content() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:p><w:r><w:t>Body</w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:endnoteReference w:id="1"/></w:r></w:p>
</w:body></w:document>"#
        );
        let footnotes_xml = format!(
            r#"<w:footnotes xmlns:w="{NOTES_DOCUMENT_NS}"><w:footnote w:id="1"><w:p><w:r><w:t>THE FOOTNOTE</w:t></w:r></w:p></w:footnote></w:footnotes>"#
        );
        let endnotes_xml = format!(
            r#"<w:endnotes xmlns:w="{NOTES_DOCUMENT_NS}"><w:endnote w:id="1"><w:p><w:r><w:t>THE ENDNOTE</w:t></w:r></w:p></w:endnote></w:endnotes>"#
        );
        let page = docx_page_content(&document_xml, &footnotes_xml, Some(&endnotes_xml)).await;
        assert!(page.starts_with("Body[^1][^2]"), "{page:?}");
        assert!(page.contains("[^1]: THE FOOTNOTE"), "{page:?}");
        assert!(page.contains("[^2]: THE ENDNOTE"), "{page:?}");
    }

    /// A reference in a table nested in a cell belongs to the outer table: it is written after it.
    #[tokio::test]
    async fn should_write_a_nested_table_note_reference_after_the_outer_table() {
        let document_xml = format!(
            r#"<w:document xmlns:w="{NOTES_DOCUMENT_NS}"><w:body>
<w:tbl><w:tr><w:tc>
<w:p><w:r><w:t>outer</w:t></w:r></w:p>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>inner</w:t></w:r><w:r><w:footnoteReference w:id="2"/></w:r></w:p></w:tc></w:tr></w:tbl>
<w:p/>
</w:tc></w:tr></w:tbl>
<w:p><w:r><w:t>Tail.</w:t></w:r></w:p>
</w:body></w:document>"#
        );
        let out = render_docx_notes(
            &document_xml,
            Some(NOTE_A_B_FOOTNOTES),
            None,
            crate::core::config::OutputFormat::Djot,
        )
        .await;
        assert!(!out.contains("inner[^"), "{out:?}");
        assert!(out.contains("[^1]\n\nTail."), "{out:?}");
        assert_eq!(out.matches("[^1]").count(), 2, "{out:?}");
    }

    #[test]
    fn should_keep_the_note_literal_out_of_annotated_run_text() {
        use crate::extraction::docx::parser::Run;
        let mut text = String::from("claim");
        let start = text.len();
        text.push_str("[^2]");
        let runs = vec![
            Run {
                text,
                bold: true,
                note_marker_ranges: std::iter::once(start..start + 4).collect(),
                ..Default::default()
            },
            Run::new(" tail".into()),
        ];
        let (text, annotations, _) = collect_run_annotations(&runs);
        assert_eq!(text, "claim tail");
        assert!(
            annotations.iter().all(|a| (a.start, a.end) == (0, 5)),
            "the bold span must cover `claim` only: {annotations:?}"
        );
    }

    #[cfg(any(feature = "ocr", feature = "ocr-wasm"))]
    #[tokio::test]
    async fn should_classify_images_under_the_configured_limits() {
        use crate::extractors::markdown_utils::classification_fixture;
        use crate::plugins::InternalDocumentExtractor;
        use crate::types::ImageKind;

        let mut zip = zip::ZipWriter::new_append(std::io::Cursor::new(build_test_docx_with_files(
            &FORGED_MEDIA_DOCUMENT_XML.replace("914400", "952500"),
            &[("word/_rels/document.xml.rels", FORGED_MEDIA_RELS_XML)],
        )))
        .expect("archive reopens");
        zip.start_file("word/media/bomb.png", zip::write::SimpleFileOptions::default())
            .expect("media member");
        std::io::Write::write_all(&mut zip, &classification_fixture::png()).expect("media bytes");
        let docx = zip.finish().expect("archive").into_inner();

        for (limits, expected) in [
            (ExtractionConfig::default(), (ImageKind::Chart, 0.60)),
            (
                classification_fixture::limits_refusing_the_image(),
                (ImageKind::Unknown, 0.50),
            ),
        ] {
            let config = ExtractionConfig {
                images: Some(crate::core::config::ImageExtractionConfig::default()),
                use_cache: false,
                ..limits
            };
            let document = DocxExtractor::new()
                .extract_content(
                    &docx,
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                    &config,
                )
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

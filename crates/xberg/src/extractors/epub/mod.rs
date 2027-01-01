//! Native EPUB extractor using permissive-licensed dependencies.
//!
//! This extractor provides native Rust-based EPUB extraction without GPL-licensed
//! dependencies, extracting:
//! - Metadata from OPF (Open Packaging Format) using Dublin Core standards
//! - Content from XHTML files in spine order
//! - Proper handling of EPUB2 and EPUB3 formats
//!
//! Uses only permissive-licensed crates:
//! - `zip` (MIT/Apache) - for reading EPUB container
//! - `roxmltree` (MIT) - for parsing XML
//! - `html-to-markdown-rs` (MIT) - for checking XHTML and reporting what a conversion would lose

mod content;
#[cfg(feature = "office")]
mod embedded;
pub(crate) use content::expand_named_entities;
mod metadata;
mod parsing;

use crate::Result;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::extraction::package::{Package, optional};
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::Metadata;
use crate::types::ProcessingWarning;
use crate::types::internal::InternalDocument;
use crate::types::internal_builder::InternalDocumentBuilder;
use crate::types::metadata::{EpubMetadata, FormatMetadata};
use crate::types::uri::{ExtractedUri, UriKind, classify_uri};
#[cfg(feature = "office")]
use crate::{
    extraction::html::structure::{
        InlineLine, THEMATIC_BREAK_FORMAT, TreeOptions, TreeWalk, build_document_structure_for_tree, resolve_address,
    },
    rendering::common::safe_image_url,
    types::internal::{
        HARD_LINE_BREAKS_ATTRIBUTE, IMAGE_TITLE_ATTRIBUTE, LIST_ITEM_BLOCK_ATTRIBUTE,
        MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE, MARKDOWN_INLINE_IMAGES_ATTRIBUTE, MarkdownInlineImage,
        MarkdownInlineImages, TASK_STATE_ATTRIBUTE,
    },
    types::render_settings::RenderSettings,
};
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
use std::io::Cursor;

use crate::security::{SecurityBudget, SecurityError, SecurityLimits};
use content::extract_text_from_xhtml_budgeted;
use metadata::{build_additional_metadata, parse_opf};
use parsing::{parse_container_xml, parse_encrypted_members, read_file_from_zip, resolve_path};

const MARKUP_SWITCH_NAMESPACES: &[&str] = &[content::XHTML_NAMESPACE, content::MATHML_NAMESPACE];
const PLAIN_SWITCH_NAMESPACES: &[&str] = &[content::XHTML_NAMESPACE];
#[cfg_attr(alef, alef(skip))]
/// EPUB format extractor using permissive-licensed dependencies.
///
/// Extracts content and metadata from EPUB files (both EPUB2 and EPUB3)
/// using native Rust parsing without GPL-licensed dependencies.
pub struct EpubExtractor;

impl EpubExtractor {
    fn spine_references_asset(spine_documents: &[content::EpubSpineDocument], asset_path: &str) -> bool {
        spine_documents.iter().any(|document| {
            let Ok(parsed) = roxmltree::Document::parse(&document.xhtml) else {
                return false;
            };
            let document_dir = document
                .file_path
                .rsplit_once('/')
                .map(|(directory, _)| directory)
                .unwrap_or("");

            parsed.descendants().filter(|node| node.is_element()).any(|node| {
                node.tag_name().name().eq_ignore_ascii_case("img")
                    && node.attribute("src").is_some_and(|source| {
                        resolve_path(document_dir, source).is_ok_and(|resolved| resolved.path == asset_path)
                    })
            })
        })
    }

    /// Create a new EPUB extractor.
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for EpubExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "office")]
impl EpubExtractor {
    /// The warnings of converting one spine document, such as for an inline image that cannot be
    /// decoded or markup nested past the conversion's depth limit. The document is rendered from
    /// the element tree, so the converted text is not kept.
    fn check_spine_document(
        file_path: &str,
        xhtml: &str,
        output_format: &OutputFormat,
        html_options: Option<html_to_markdown_rs::ConversionOptions>,
    ) -> Vec<ProcessingWarning> {
        let mut warnings = Vec::new();
        match crate::extraction::html::convert_html_to_text_checking_images(
            xhtml,
            html_options,
            Some(output_format.clone()),
        ) {
            Ok((_, _, conversion_warnings)) => crate::extraction::html::push_conversion_warnings(
                &mut warnings,
                EPUB_WARNING_SOURCE,
                &format!("XHTML conversion of spine item '{file_path}'"),
                &conversion_warnings,
            ),
            Err(err) => warnings.push(ProcessingWarning {
                source: Cow::Borrowed(EPUB_WARNING_SOURCE),
                message: Cow::Owned(format!("XHTML conversion failed for spine item '{file_path}': {err}")),
            }),
        }
        warnings
    }

    /// Build an `InternalDocument` from the EPUB spine.
    ///
    /// Walks each chapter's XHTML content using the HTML structure walker,
    /// emitting elements via `InternalDocumentBuilder`. Captures TOC-to-chapter
    /// relationships where possible by linking chapter headings.
    ///
    /// If `cover_image_path` is provided, the cover image is extracted from the
    /// archive and emitted as the first Image element.
    fn build_internal_document(
        package: &mut Package<Cursor<&[u8]>>,
        spine_documents: &mut [content::EpubSpineDocument],
        cover_image_path: Option<&str>,
        budget: &mut SecurityBudget,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        use crate::types::internal::{ElementKind, InternalElement};

        let mut builder = InternalDocumentBuilder::new("epub");
        let keep_image_bytes = config.needs_image_data();

        let wants_markup = matches!(
            config.output_format,
            OutputFormat::Markdown | OutputFormat::Djot | OutputFormat::DocTags
        );
        // Markdown and Djot write what a conversion of the chapters would: its choice of content,
        // and the constructs that only markup holds. Other outputs change only when the caller's
        // options say so. ~keep
        let writes_markup = matches!(config.output_format, OutputFormat::Markdown | OutputFormat::Djot);
        let html_options = super::html::apply_content_filter_to_html_options(
            config.html_options.clone(),
            config.content_filter.as_ref(),
        );
        let selection = html_options.clone().or_else(|| {
            writes_markup
                .then(|| crate::extraction::html::resolve_conversion_options(None, config.output_format.clone()))
        });
        let mut inline_formulas = Vec::new();
        let mut warnings: Vec<ProcessingWarning> = Vec::new();
        // The index in `doc.images` of the next picture pushed.
        let mut image_count = 0u32;

        if let Some(cover_path) = cover_image_path
            && !Self::spine_references_asset(spine_documents, cover_path)
        {
            let mut buf = Vec::new();
            if keep_image_bytes {
                let read = package.read_member(cover_path);
                buf = optional(read)?.flatten().unwrap_or_default();
            } else if package
                .archive_mut()
                .by_name(cover_path)
                .is_ok_and(|entry| entry.size() > 0)
            {
                // Nothing reads the bytes: the image is recorded without them, as the other
                // container extractors do, and the archive member is not inflated.
                buf.push(0);
            }
            if !buf.is_empty() {
                if !keep_image_bytes {
                    buf.clear();
                }
                let fmt = cover_path
                    .rsplit('.')
                    .next()
                    .map(|ext| match ext.to_lowercase().as_str() {
                        "jpg" | "jpeg" => "jpeg",
                        "png" => "png",
                        "gif" => "gif",
                        "webp" => "webp",
                        "svg" => "svg",
                        "bmp" => "bmp",
                        _ => "png",
                    })
                    .unwrap_or("png");

                let image = crate::types::ExtractedImage {
                    data: bytes::Bytes::from(buf),
                    format: Cow::Owned(fmt.to_string()),
                    image_index: 0,
                    page_number: Some(0),
                    width: None,
                    height: None,
                    colorspace: None,
                    bits_per_component: None,
                    is_mask: false,
                    description: Some("Cover".to_string()),
                    ocr_result: None,
                    bounding_box: None,
                    source_path: None,
                    image_kind: None,
                    kind_confidence: None,
                    cluster_id: None,
                    caption: None,
                    qr_codes: Vec::new(),
                };
                builder.push_image(Some("Cover"), image, None, None);
                image_count += 1;
            }
        }

        let mut table_limit_reached = false;
        let mut table_count = 0usize;
        // Each table that column placement padded, by index, with its rows as written.
        let mut padded_tables: Vec<PaddedTable> = Vec::new();
        let spine_count = spine_documents.len();
        for (index, spine_doc) in spine_documents.iter_mut().enumerate() {
            if budget.step().is_err() {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed(EPUB_WARNING_SOURCE),
                    message: Cow::Owned(format!(
                        "Iteration limit reached; {} of {} spine items were not extracted (first skipped: '{}')",
                        spine_count - index,
                        spine_count,
                        spine_doc.file_path
                    )),
                });
                break;
            }

            let file_path = &spine_doc.file_path;
            let supported_namespaces = if wants_markup {
                MARKUP_SWITCH_NAMESPACES
            } else {
                PLAIN_SWITCH_NAMESPACES
            };
            // The chapter is read once and its source is not kept past it: the spine's XHTML would
            // otherwise stay in memory, whole, until the last chapter is done.
            let source_xhtml = std::mem::take(&mut spine_doc.xhtml);
            let resolved_xhtml = content::resolve_epub_switch_elements(&source_xhtml, supported_namespaces);
            let sanitized: &str = &resolved_xhtml;

            if wants_markup {
                warnings.extend(Self::check_spine_document(
                    file_path,
                    sanitized,
                    &config.output_format,
                    html_options.clone(),
                ));
            }

            let _ = budget.account_text(sanitized.len());

            if extract_text_from_xhtml_budgeted(sanitized, budget).is_empty() && !content::has_image_markup(sanitized) {
                continue;
            }

            let default_limits = SecurityLimits::default();
            let TreeWalk {
                structure: chapter_structure,
                cell_marks,
                inline_formulas: chapter_formulas,
                excluded,
                depth_limit,
                base_url,
                inline_lines,
                open_table_resume,
                open_table_skips,
                formula_spans,
            } = build_document_structure_for_tree(
                sanitized,
                config.security_limits.as_ref().unwrap_or(&default_limits),
                config.runtime.cancel_token.as_ref(),
                &TreeOptions {
                    selection: selection.as_ref(),
                    markup: writes_markup,
                    inline_math: config.output_format == OutputFormat::Markdown,
                },
            );
            inline_formulas.extend(chapter_formulas);
            // Markdown, Djot and DocTags take this warning from the conversion of the chapter.
            if let Some(max_depth) = depth_limit.filter(|_| !wants_markup) {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed(EPUB_WARNING_SOURCE),
                    message: Cow::Owned(format!(
                        "Spine item '{file_path}' nests past the depth limit of {max_depth}; only the text below it was kept"
                    )),
                });
            }

            // The plain-text fallback reads the whole chapter, which would bring back what was
            // left out on purpose. ~keep
            if chapter_structure.nodes.is_empty() && !excluded {
                let chapter_title =
                    extract_title_from_xhtml(sanitized).unwrap_or_else(|| format!("Chapter {}", index + 1));
                builder.push_heading(1, &chapter_title, None, None);
                push_recovered_text(&mut builder, &extract_text_from_xhtml_budgeted(sanitized, budget));
            } else {
                let mut first_heading_idx: Option<u32> = None;
                // `nodes` is flat and a child always follows its parent, so each node's subtree
                // ends at the highest index among its descendants. One reverse pass finds them
                // all, however deeply the quotes nest. ~keep
                let mut subtree_end: Vec<usize> = (0..chapter_structure.nodes.len()).collect();
                for (node_index, node) in chapter_structure.nodes.iter().enumerate().rev() {
                    for child in &node.children {
                        subtree_end[node_index] = subtree_end[node_index].max(subtree_end[child.0 as usize]);
                    }
                }
                // Each line that holds pictures, with its element, and each picture as the line
                // writes it, by its node.
                let mut lines_by_node: AHashMap<usize, InlineLine> = inline_lines
                    .into_iter()
                    .map(|line| (line.node as usize, line))
                    .collect();
                let mut placed_lines: Vec<(u32, InlineLine)> = Vec::new();
                let mut line_images: AHashMap<u32, Option<MarkdownInlineImage>> = AHashMap::new();
                // Each open quote or list with the index its subtree ends at, the innermost last.
                let mut open_containers: Vec<(usize, OpenContainer)> = Vec::new();
                for (node_index, node) in chapter_structure.nodes.iter().enumerate() {
                    use crate::types::document_structure::NodeContent;

                    while let Some(&(end, container)) = open_containers.last()
                        && node_index > end
                    {
                        container.close(&mut builder);
                        open_containers.pop();
                    }

                    let first_element = builder.element_count();
                    match &node.content {
                        // The blockquote container itself is recorded (issue #127): its
                        // children still follow as ordinary flat entries in `nodes`, so the
                        // quote markers just need to bracket them.
                        NodeContent::Quote => {
                            builder.push_quote_start();
                            open_containers.push((subtree_end[node_index], OpenContainer::Quote));
                        }
                        NodeContent::Heading { level, text } => {
                            let idx = builder.push_heading(*level, text, None, None);
                            builder.set_annotations(idx, node.annotations.clone());
                            if first_heading_idx.is_none() {
                                first_heading_idx = Some(idx);
                            }
                            collect_annotation_uris(&node.annotations, text, &mut builder);
                        }
                        NodeContent::Paragraph { text } => {
                            let idx = builder.push_paragraph(text, node.annotations.clone(), None, None);
                            if writes_markup && text.contains('\n') {
                                builder.merge_attribute(idx, HARD_LINE_BREAKS_ATTRIBUTE, "true");
                            }
                            collect_annotation_uris(&node.annotations, text, &mut builder);
                            if let Some(line) = lines_by_node.remove(&node_index) {
                                line_images.extend(line.images.iter().map(|(image, _)| (*image, None)));
                                placed_lines.push((idx, line));
                            }
                        }
                        // A list with no item holds nothing to bracket.
                        NodeContent::List { ordered } if !node.children.is_empty() => {
                            builder.push_list(*ordered);
                            let list = OpenContainer::List { ordered: *ordered };
                            open_containers.push((subtree_end[node_index], list));
                        }
                        NodeContent::ListItem { text } => {
                            let ordered = open_containers
                                .iter()
                                .rev()
                                .find_map(|(_, container)| match container {
                                    OpenContainer::List { ordered } => Some(*ordered),
                                    OpenContainer::Quote => None,
                                })
                                .unwrap_or(false);
                            let idx = builder.push_list_item(text, ordered, node.annotations.clone(), None, None);
                            if writes_markup && text.contains('\n') {
                                builder.merge_attribute(idx, HARD_LINE_BREAKS_ATTRIBUTE, "true");
                            }
                            if let Some(state) = node_attribute(node, TASK_STATE_ATTRIBUTE) {
                                builder.merge_attribute(idx, TASK_STATE_ATTRIBUTE, state);
                            }
                            collect_annotation_uris(&node.annotations, text, &mut builder);
                            if let Some(line) = lines_by_node.remove(&node_index) {
                                line_images.extend(line.images.iter().map(|(image, _)| (*image, None)));
                                placed_lines.push((idx, line));
                            }
                        }
                        NodeContent::Table { grid } => {
                            let placed = crate::extraction::grid_flatten::flatten_positioned_cells_with_roles(
                                grid.rows as usize,
                                grid.cells
                                    .iter()
                                    .map(|c| (c.row, c.row_span, c.col_span, c.is_header, c.content.clone())),
                                budget,
                            );
                            let (cells, positions) = match placed {
                                Ok((cells, placed)) => {
                                    let positions: Vec<(u32, u32)> =
                                        placed.cells.iter().map(|cell| (cell.row, cell.col)).collect();
                                    (cells, positions)
                                }
                                Err(error @ SecurityError::TooManyCells { .. }) => {
                                    if !table_limit_reached {
                                        table_limit_reached = true;
                                        warnings.push(ProcessingWarning {
                                            source: Cow::Borrowed(EPUB_WARNING_SOURCE),
                                            message: Cow::Owned(format!(
                                                "{error}; the cells of this and later tables are not placed under their columns"
                                            )),
                                        });
                                    }
                                    (cells_as_written(grid), positions_as_written(grid))
                                }
                                Err(error) => return Err(error.into()),
                            };
                            if !cells.is_empty() {
                                let marks = cell_marks.get(&(node_index as u32)).map_or(&[][..], Vec::as_slice);
                                let records = |cells: &[Vec<String>], positions: &[(u32, u32)]| {
                                    crate::rendering::table_math::validated_annotations(
                                        cells,
                                        crate::extraction::html::structure::cell_annotation_records(marks, positions),
                                    )
                                };
                                let annotations = records(&cells, &positions);
                                let as_written = cells_as_written(grid);
                                if grid_size(&cells) > grid_size(&as_written) {
                                    let written = records(&as_written, &positions_as_written(grid));
                                    padded_tables.push((table_count, as_written, written));
                                }
                                table_count += 1;
                                let has_header = grid.cells.iter().any(|cell| cell.row == 0 && cell.is_header);
                                builder.push_table_from_cells_with_header(&cells, has_header, None, None, None);
                                builder.set_last_table_cell_annotations(annotations);
                                for (annotations, cell) in marks.iter().zip(&grid.cells) {
                                    collect_annotation_uris(annotations, &cell.content, &mut builder);
                                }
                            }
                        }
                        NodeContent::Code { text, language } => {
                            builder.push_code(text, language.as_deref(), None, None);
                        }
                        NodeContent::Formula { text } => {
                            builder.push_formula(text, None, None);
                        }
                        NodeContent::Image { description, src, .. } => {
                            // The archive is read by the address as written; markup names the
                            // picture by the resolved one.
                            let address = src.as_deref().map(|src| resolve_address(base_url.as_ref(), src));
                            if let Some(img_src) = &address
                                && !img_src.is_empty()
                            {
                                builder.push_uri(ExtractedUri {
                                    url: img_src.clone(),
                                    label: description.clone(),
                                    page: Some((index + 1) as u32),
                                    kind: UriKind::Image,
                                });
                            }
                            let xhtml_dir = file_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                            let resolved = src
                                .as_ref()
                                .and_then(|img_src| Some((img_src, resolve_path(xhtml_dir, img_src).ok()?)));
                            let bytes = match &resolved {
                                Some((_, resolved)) if keep_image_bytes => {
                                    let read = package.read_member(&resolved.path);
                                    optional(read)?.flatten()
                                }
                                Some((_, resolved)) => package
                                    .archive_mut()
                                    .by_name(&resolved.path)
                                    .is_ok_and(|member| member.size() > 0)
                                    .then(|| vec![0]),
                                None => None,
                            };
                            let image_data = resolved.zip(bytes).and_then(|((img_src, _), mut buf)| {
                                if buf.is_empty() {
                                    return None;
                                }
                                let fmt = img_src
                                    .rsplit('.')
                                    .next()
                                    .map(|ext| match ext.to_lowercase().as_str() {
                                        "jpg" | "jpeg" => "jpeg",
                                        "png" => "png",
                                        "gif" => "gif",
                                        "webp" => "webp",
                                        "svg" => "svg",
                                        "bmp" => "bmp",
                                        _ => "png",
                                    })
                                    .unwrap_or("png");
                                if !keep_image_bytes {
                                    buf.clear();
                                }
                                Some((buf, fmt.to_string()))
                            });

                            let (element, url) = if let Some((data, format)) = image_data {
                                // The name the renderers give the picture in markup.
                                let url = match address.as_deref().and_then(safe_image_url) {
                                    _ if !data.is_empty() => format!("image_{image_count}.{format}"),
                                    Some(address) if writes_markup => address.to_string(),
                                    _ => format!("image_{image_count}.bin"),
                                };
                                let image = crate::types::ExtractedImage {
                                    data: bytes::Bytes::from(data),
                                    format: Cow::Owned(format),
                                    image_index: 0,
                                    page_number: Some((index + 1) as u32),
                                    width: None,
                                    height: None,
                                    colorspace: None,
                                    bits_per_component: None,
                                    is_mask: false,
                                    description: description.clone(),
                                    ocr_result: None,
                                    bounding_box: None,
                                    // Names the picture in markup when its bytes are not kept. ~keep
                                    source_path: address.clone().filter(|_| writes_markup),
                                    image_kind: None,
                                    kind_confidence: None,
                                    cluster_id: None,
                                    caption: None,
                                    qr_codes: Vec::new(),
                                };
                                let idx = builder.push_image(description.as_deref(), image, None, None);
                                image_count += 1;
                                if let Some(title) = node_attribute(node, "title") {
                                    builder.merge_attribute(idx, IMAGE_TITLE_ATTRIBUTE, title);
                                }
                                (idx, url)
                            } else {
                                let text_val = description.as_deref().unwrap_or("");
                                let elem =
                                    InternalElement::text(ElementKind::Image { image_index: u32::MAX }, text_val, 0);
                                let url = address.as_deref().and_then(safe_image_url).unwrap_or_default();
                                (builder.push_element(elem), url.to_string())
                            };
                            if let Some(picture) = line_images.get_mut(&(node_index as u32)) {
                                builder.merge_attribute(element, MARKDOWN_IMAGE_IN_SENTENCE_ATTRIBUTE, "true");
                                *picture = Some(MarkdownInlineImage {
                                    alt: description.clone().unwrap_or_default(),
                                    url,
                                    picture: None,
                                    title: node_attribute(node, "title").map(str::to_string),
                                    link: None,
                                });
                            }
                        }
                        NodeContent::Group {
                            heading_text: Some(_), ..
                        } => {}
                        // Issue #127: these kinds used to fall into the catch-all below and
                        // be dropped entirely, even though the upstream HTML structure
                        // walker (`extraction::html::structure`) does produce them (e.g.
                        // `DefinitionItem` for `<dl>/<dt>/<dd>`). ~keep
                        NodeContent::DefinitionList => {}
                        NodeContent::DefinitionItem { term, definition } => {
                            builder.push_definition_term(term, None);
                            builder.push_definition_description(definition, None);
                        }
                        NodeContent::Citation { key, text } => {
                            builder.push_citation(text, key, None);
                        }
                        NodeContent::Admonition { kind, title } => {
                            builder.push_admonition(kind, title.as_deref(), None);
                        }
                        NodeContent::Title { text } => {
                            builder.push_heading(1, text, None, None);
                        }
                        NodeContent::PageBreak => {
                            builder.push_page_break();
                        }
                        NodeContent::RawBlock { format, .. } if format == THEMATIC_BREAK_FORMAT => {
                            builder.push_thematic_break(None);
                        }
                        NodeContent::RawBlock { format, content } => {
                            builder.push_raw_block(format, content, None);
                        }
                        _ => {}
                    }
                    // A block the item holds after its own text stays in the item where blocks
                    // nest by indentation (Djot).
                    let holds_block = matches!(
                        node.content,
                        NodeContent::Paragraph { .. }
                            | NodeContent::Table { .. }
                            | NodeContent::Image { .. }
                            | NodeContent::Code { .. }
                            | NodeContent::Formula { .. }
                    );
                    if holds_block
                        && node.parent.is_some_and(|parent| {
                            matches!(
                                chapter_structure.nodes[parent.0 as usize].content,
                                NodeContent::ListItem { .. }
                            )
                        })
                    {
                        for element in first_element..builder.element_count() {
                            builder.merge_attribute(element, LIST_ITEM_BLOCK_ATTRIBUTE, "true");
                        }
                    }
                }

                for (_, container) in open_containers.into_iter().rev() {
                    container.close(&mut builder);
                }
                place_line_images(&mut builder, placed_lines, line_images);

                let _ = first_heading_idx;

                // An unclosed table lost its rows and the text after them. The structure holds
                // everything before them, caption pictures included, so only the text from
                // there on is read from the source: nothing is written twice. It lands after
                // the chapter's nodes, outside a list or quote the table stood in.
                if let Some(resume) = open_table_resume.filter(|_| !excluded)
                    && let Some(tail) = sanitized.get(resume..)
                {
                    // An equation a node already holds is cut out of the tail; one that is not
                    // a node (a Markdown cell's) is still read from it.
                    let mut kept = String::with_capacity(tail.len());
                    let mut from = resume;
                    let mut prev = None;
                    let mut scan = None;
                    // A caption after a row is a node already too, and the rows before it are not.
                    let mut spans = formula_spans;
                    spans.extend(open_table_skips);
                    let spans = coalesce_spans_from(spans, resume);
                    for (index, span) in spans.iter().enumerate() {
                        let segment = &sanitized[from..span.start];
                        kept.push_str(segment);
                        prev = advance_prev(prev, segment);
                        // A gap only where the cut would fuse two words (`Before<math/>after`); the
                        // original spacing stays where punctuation or a block edge meets the cut.
                        if cut_fuses_words(prev, sanitized, span.end, &spans[index + 1..], &mut scan) {
                            kept.push(' ');
                            prev = Some(' ');
                        }
                        from = span.end;
                    }
                    kept.push_str(&sanitized[from..]);
                    push_recovered_text(&mut builder, &extract_text_from_xhtml_budgeted(&kept, budget));
                }
            }
        }

        // These equations stay in the text that holds them, so they are recorded as formulas
        // without elements of their own.
        for latex in inline_formulas {
            builder.record_formula(&latex, None);
        }

        let mut doc = builder.build();
        doc.processing_warnings.extend(warnings);
        unpad_tables_over_limit(&mut doc, padded_tables, config);
        doc.render_settings = RenderSettings::from_conversion_options(
            &crate::extraction::html::resolve_conversion_options(html_options, config.output_format.clone()),
        );
        // The chapters are read without their heads, so no conversion of them writes front matter.
        doc.render_settings.front_matter = false;
        doc.render_settings.pad_tables = false;

        Ok(doc)
    }
}

/// What a cut sees on its left: the last visible character kept so far, `None` at the start of
/// the tail or after a block boundary. Carried forward so each retained segment is read once;
/// walking back through `kept` from every cut revisits the same run of inline tags when no
/// visible text sits between two cuts.
#[cfg(feature = "office")]
fn advance_prev(mut prev: Option<char>, segment: &str) -> Option<char> {
    let mut rest = segment;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && let Some(close) = rest.find('>')
        {
            if content::is_block_tag(&rest[..=close]) {
                prev = None;
            }
            let hidden = content::opens_hidden_body(&rest[1..close]);
            rest = &rest[close + 1..];
            // A script or style body is dropped by the recovery, so it is never the text to the left.
            if let Some(name) = hidden {
                rest = content::hidden_body_len(rest, name).map_or("", |len| &rest[len..]);
            }
            continue;
        }
        if let Some((decoded, len)) = content::decode_reference_at(rest) {
            prev = Some(decoded);
            rest = &rest[len..];
            continue;
        }
        prev = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    prev
}

/// What a cut sees on its right, read from `at` in the source, inline tags looked through. The
/// equations still to be cut (`later`, coalesced and sorted) count as absent: the scan jumps over
/// each one it meets, so the text inside the next removed equation never decides the spacing. The
/// last scan is kept as `(from, stop, result)`: a later cut that starts inside the stretch it
/// crossed gets the same answer, so tags-only stretches and the equations between them are
/// crossed once.
#[cfg(feature = "office")]
type NextScan = Option<(usize, usize, Option<char>)>;

#[cfg(feature = "office")]
fn next_visible(src: &str, at: usize, later: &[std::ops::Range<usize>], scan: &mut NextScan) -> Option<char> {
    if let Some((from, stop, result)) = *scan
        && (from..=stop).contains(&at)
    {
        return result;
    }
    let mut pos = at;
    let mut cursor = 0;
    let result = loop {
        // A span ends strictly after `pos` or is behind it for good; `pos` only moves forward.
        while later.get(cursor).is_some_and(|span| span.end <= pos) {
            cursor += 1;
        }
        if let Some(span) = later.get(cursor)
            && span.start <= pos
        {
            pos = span.end;
            continue;
        }
        let tail = &src[pos..];
        let Some(c) = tail.chars().next() else { break None };
        if c == '<' {
            let Some(close) = tail.find('>') else { break None };
            if content::is_block_tag(&tail[..=close]) {
                break None;
            }
            let hidden = content::opens_hidden_body(&tail[1..close]);
            pos += close + 1;
            // Its body is dropped by the recovery, so what it holds never decides the spacing.
            if let Some(name) = hidden {
                let Some(len) = content::hidden_body_len(&src[pos..], name) else {
                    break None;
                };
                pos += len;
            }
            continue;
        }
        break Some(content::decode_reference_at(tail).map_or(c, |(decoded, _)| decoded));
    };
    *scan = Some((at, pos, result));
    result
}

/// Whether removing an equation between the text kept so far (`prev`, see `advance_prev`) and
/// the source from `at` would glue a word to the next one. `later` are the equations still to
/// be cut; they are coalesced, so none starts where another ends.
#[cfg(feature = "office")]
fn cut_fuses_words(
    prev: Option<char>,
    src: &str,
    at: usize,
    later: &[std::ops::Range<usize>],
    scan: &mut NextScan,
) -> bool {
    match (prev, next_visible(src, at, later, scan)) {
        (Some(p), Some(n)) => content::words_fuse(p, n),
        _ => false,
    }
}

/// The ranges of `spans` that start at or after `from`, in source order, with touching ranges
/// merged. One pass over the result then visits each cut once: a cut never has to look up its
/// neighbour, so a chapter of many separate equations costs linear time, not quadratic.
#[cfg(feature = "office")]
fn coalesce_spans_from(spans: Vec<std::ops::Range<usize>>, from: usize) -> Vec<std::ops::Range<usize>> {
    let mut ordered: Vec<_> = spans.into_iter().filter(|span| span.start >= from).collect();
    // The walker records them in document order already; sorting keeps the merge below correct
    // if that ever changes, and costs a single linear scan on sorted input.
    ordered.sort_by_key(|span| span.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::with_capacity(ordered.len());
    for span in ordered {
        match merged.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => merged.push(span),
        }
    }
    merged
}

/// Write the plain text of a chapter, or of the tail of one, as paragraphs and formulas.
#[cfg(feature = "office")]
fn push_recovered_text(builder: &mut InternalDocumentBuilder, text: &str) {
    for paragraph in text.split("\n\n") {
        let trimmed = paragraph.trim();
        if trimmed.is_empty() {
            continue;
        }
        // MathML subtrees are converted to LaTeX and isolated as their own `$$...$$` block by
        // `content::render_math_element`; route those through `push_formula`. ~keep
        if let Some(latex) = trimmed.strip_prefix("$$").and_then(|rest| rest.strip_suffix("$$")) {
            builder.push_formula(latex, None, None);
        } else {
            builder.push_paragraph(trimmed, vec![], None, None);
        }
    }
}

/// Record on each paragraph or list item where the pictures of its line stand.
#[cfg(feature = "office")]
fn place_line_images(
    builder: &mut InternalDocumentBuilder,
    lines: Vec<(u32, InlineLine)>,
    mut pictures: AHashMap<u32, Option<MarkdownInlineImage>>,
) {
    for (element, line) in lines {
        let images = line
            .images
            .into_iter()
            .filter_map(|(node, link)| {
                let mut picture = pictures.remove(&node).flatten()?;
                if let Some((url, _)) = &link {
                    builder.push_uri(ExtractedUri {
                        url: url.clone(),
                        label: (!picture.alt.is_empty()).then(|| picture.alt.clone()),
                        page: None,
                        kind: classify_uri(url),
                    });
                }
                picture.link = link;
                Some(picture)
            })
            .collect();
        let value = serde_json::to_string(&MarkdownInlineImages {
            text: line.marked,
            images,
        })
        .expect("marked text and pictures are always serialisable");
        builder.merge_attribute(element, MARKDOWN_INLINE_IMAGES_ATTRIBUTE, value);
    }
}

/// A container the element stream brackets with a start and an end marker.
#[cfg(feature = "office")]
#[derive(Clone, Copy)]
enum OpenContainer {
    Quote,
    List { ordered: bool },
}

#[cfg(feature = "office")]
impl OpenContainer {
    fn close(self, builder: &mut InternalDocumentBuilder) {
        match self {
            Self::Quote => builder.push_quote_end(),
            Self::List { .. } => builder.end_list(),
        }
    }
}

/// The cells a table counts for against `max_table_cells`.
#[cfg(feature = "office")]
fn grid_size(rows: &[Vec<String>]) -> usize {
    rows.len() * rows.iter().map(Vec::len).max().unwrap_or(0)
}

/// A table padded by its spans: its index, and its rows and cell annotations as written.
#[cfg(feature = "office")]
type PaddedTable = (usize, Vec<Vec<String>>, Vec<crate::types::TableCellAnnotation>);

/// Placing cells under their columns pads a table to the columns its spans cover, which can take the
/// finished document past `max_table_cells`. Every padded table gets its rows back as written then,
/// so a book whose written cells fit the limit still extracts.
#[cfg(feature = "office")]
fn unpad_tables_over_limit(doc: &mut InternalDocument, padded_tables: Vec<PaddedTable>, config: &ExtractionConfig) {
    let default_limits = SecurityLimits::default();
    let limits = config.security_limits.as_ref().unwrap_or(&default_limits);
    let Err(error) = crate::security::enforce_table_cell_limit(doc, limits) else {
        return;
    };
    if padded_tables.is_empty() {
        return;
    }
    for (index, rows, cell_annotations) in padded_tables {
        if let Some(table) = doc.tables.get_mut(index) {
            table.cells = rows;
            table.cell_annotations = cell_annotations;
        }
    }
    doc.processing_warnings.push(ProcessingWarning {
        source: Cow::Borrowed(EPUB_WARNING_SOURCE),
        message: Cow::Owned(format!(
            "{error}; the cells of tables with spans are not placed under their columns"
        )),
    });
}

/// Each row's cells in order, ignoring columns that spans cover.
#[cfg(feature = "office")]
fn cells_as_written(grid: &crate::types::document_structure::TableGrid) -> Vec<Vec<String>> {
    let mut rows = vec![Vec::new(); grid.rows as usize];
    for cell in &grid.cells {
        if let Some(row) = rows.get_mut(cell.row as usize) {
            row.push(cell.content.clone());
        }
    }
    rows
}

/// Where [`cells_as_written`] puts each cell, in the order of the grid's cells.
#[cfg(feature = "office")]
fn positions_as_written(grid: &crate::types::document_structure::TableGrid) -> Vec<(u32, u32)> {
    let mut widths = vec![0u32; grid.rows as usize];
    grid.cells
        .iter()
        .map(|cell| match widths.get_mut(cell.row as usize) {
            Some(width) => {
                let position = (cell.row, *width);
                *width += 1;
                position
            }
            None => (cell.row, u32::MAX),
        })
        .collect()
}

/// The value of a structure node's attribute.
#[cfg(feature = "office")]
fn node_attribute<'a>(node: &'a crate::types::document_structure::DocumentNode, key: &str) -> Option<&'a str> {
    node.attributes.as_ref()?.get(key).map(String::as_str)
}

/// `ProcessingWarning::source` for every warning this module emits.
#[cfg(feature = "office")]
const EPUB_WARNING_SOURCE: &str = "epub";

/// Extract URIs from document structure annotations (link annotations).
#[cfg(feature = "office")]
fn collect_annotation_uris(
    annotations: &[crate::types::document_structure::TextAnnotation],
    text: &str,
    builder: &mut InternalDocumentBuilder,
) {
    use crate::types::document_structure::AnnotationKind;

    for ann in annotations {
        if let AnnotationKind::Link { url, .. } = &ann.kind
            && !url.is_empty()
        {
            let label = text
                .get(ann.start as usize..ann.end as usize)
                .filter(|label| !label.is_empty())
                .map(str::to_string);
            builder.push_uri(ExtractedUri {
                url: url.clone(),
                label,
                page: None,
                kind: classify_uri(url),
            });
        }
    }
}

/// Extract the first heading text from XHTML content.
#[cfg(feature = "office")]
fn extract_title_from_xhtml(xhtml: &str) -> Option<String> {
    let sanitized = content::normalize_xhtml(xhtml);
    let doc = roxmltree::Document::parse(&sanitized).ok()?;

    for node in doc.root().descendants() {
        if node.is_element() {
            let tag = node.tag_name().name().to_ascii_lowercase();
            if matches!(tag.as_str(), "h1" | "h2" | "h3") {
                let text: String = node
                    .descendants()
                    .filter(|n| n.is_text())
                    .filter_map(|n| n.text())
                    .collect::<Vec<_>>()
                    .join("");
                let trimmed = text.trim().to_string();
                if !trimmed.is_empty() {
                    return Some(trimmed);
                }
            }
        }
    }
    None
}

impl Plugin for EpubExtractor {
    fn name(&self) -> &str {
        "epub-extractor"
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

#[cfg(feature = "office")]
fn extract_epub_sync(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<(InternalDocument, Vec<embedded::Object>)> {
    tracing::debug!(format = "epub", size_bytes = content.len(), "extraction starting");
    let mut budget = SecurityBudget::from_config(config);
    let cursor = Cursor::new(content);

    let archive = zip::ZipArchive::new(cursor).map_err(|e| crate::XbergError::Parsing {
        message: format!("Failed to open EPUB as ZIP: {}", e),
        source: None,
    })?;

    let security_limits = config.security_limits.clone().unwrap_or_default();
    let mut zip_package = Package::new(archive, &security_limits)?;

    let container_xml = read_file_from_zip(&mut zip_package, "META-INF/container.xml")?;
    let opf_path = parse_container_xml(&container_xml, security_limits.max_iterations)?;

    let manifest_dir = if let Some(last_slash) = opf_path.rfind('/') {
        opf_path[..last_slash].to_string()
    } else {
        String::new()
    };

    let opf_xml = read_file_from_zip(&mut zip_package, &opf_path)?;
    let (package, mut processing_warnings) =
        parse_opf(&opf_xml, &manifest_dir, &mut budget, security_limits.max_iterations)?;
    let additional_metadata = build_additional_metadata(&package.metadata);
    let epub_format_metadata = FormatMetadata::Epub(EpubMetadata {
        coverage: package.metadata.coverage.clone(),
        dc_format: package.metadata.format.clone(),
        relation: package.metadata.relation.clone(),
        source: package.metadata.source.clone(),
        dc_type: package.metadata.dc_type.clone(),
        cover_image: package.metadata.cover_image_href.clone(),
    });

    let mut encrypted_members = std::collections::BTreeSet::new();
    if zip_package.contains("META-INF/encryption.xml") {
        match read_file_from_zip(&mut zip_package, "META-INF/encryption.xml") {
            Ok(xml) => encrypted_members = parse_encrypted_members(&xml, security_limits.max_iterations)?,
            Err(error @ crate::XbergError::Security { .. }) => return Err(error),
            Err(error) => processing_warnings.push(ProcessingWarning {
                source: Cow::Borrowed(EPUB_WARNING_SOURCE),
                message: Cow::Owned(format!(
                    "META-INF/encryption.xml could not be read ({}); encrypted members are not detected",
                    error
                )),
            }),
        }
    }
    let (mut spine_documents, mut body_warnings) = content::read_body_documents(
        &mut zip_package,
        &package,
        &encrypted_members,
        &security_limits,
        config.runtime.cancel_token.as_ref(),
        config.strict_parse,
    )?;
    processing_warnings.append(&mut body_warnings);

    let metadata_map: AHashMap<Cow<'static, str>, serde_json::Value> = additional_metadata
        .into_iter()
        .map(|(k, v)| (Cow::Owned(k), v))
        .collect();

    let objects = match embedded::find(&spine_documents, &package, &encrypted_members, config) {
        Ok(objects) => objects,
        Err(crate::XbergError::Cancelled) => return Err(crate::XbergError::Cancelled),
        Err(error) => {
            processing_warnings.push(ProcessingWarning {
                source: Cow::Borrowed(EPUB_WARNING_SOURCE),
                message: Cow::Owned(format!("Could not inspect embedded objects: {error}")),
            });
            Vec::new()
        }
    };
    spine_documents.retain(|doc| !doc.objects_only);
    let cover_image_path = package.metadata.cover_image_href.as_deref();
    let mut doc = EpubExtractor::build_internal_document(
        &mut zip_package,
        &mut spine_documents,
        cover_image_path,
        &mut budget,
        config,
    )?;
    doc.mime_type = mime_type.to_string();
    doc.processing_warnings.extend(processing_warnings);

    let creators = package.metadata.creators;
    let subjects = package.metadata.subjects;
    doc.metadata = Metadata {
        title: package.metadata.title,
        authors: (!creators.is_empty()).then_some(creators),
        keywords: (!subjects.is_empty()).then_some(subjects),
        language: package.metadata.language,
        format: Some(epub_format_metadata),
        additional: metadata_map,
        ..Default::default()
    };
    if let Some(date) = &package.metadata.date {
        crate::extractors::frontmatter_utils::set_created_date(&mut doc.metadata, date);
    }
    crate::extractors::markdown_utils::classify_images(&mut doc.images, config);

    tracing::debug!(
        element_count = doc.elements.len(),
        format = "epub",
        "extraction complete"
    );
    let objects = embedded::read(&mut zip_package, objects, &mut doc.processing_warnings, config)?;
    Ok((doc, objects))
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for EpubExtractor {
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
        let (doc, objects) =
            crate::core::io::extract_bytes_offloaded(content, mime_type, config, extract_epub_sync).await?;
        embedded::extract(doc, objects, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let (doc, objects) =
            crate::core::io::extract_shared_offloaded(content, mime_type, config, extract_epub_sync).await?;
        embedded::extract(doc, objects, config).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        let (doc, objects) = crate::core::io::extract_path_blocking(path, mime_type, config, extract_epub_sync).await?;
        embedded::extract(doc, objects, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &["application/epub+zip"]
    }

    fn priority(&self) -> i32 {
        60
    }
}

#[cfg(all(test, feature = "office"))]
mod tests;

#[cfg(all(test, feature = "office"))]
mod part_limit_tests;

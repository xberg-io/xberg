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
//! - `html-to-markdown-rs` (MIT) - for converting XHTML to Markdown/Djot when requested

mod content;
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
use ahash::AHashMap;
use async_trait::async_trait;
use std::borrow::Cow;
use std::io::Cursor;

use crate::extractors::security::{SecurityBudget, SecurityError, SecurityLimits};
use content::extract_text_from_xhtml_budgeted;
use metadata::{build_additional_metadata, parse_opf};
use parsing::{MAX_EPUB_MEMBER_SIZE, parse_container_xml, parse_encrypted_members, read_file_from_zip, resolve_path};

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
struct RenderedSpineDocument {
    content_fragment: String,
    content_fully_converted: bool,
    warnings: Vec<ProcessingWarning>,
}

#[cfg(feature = "office")]
fn trim_trailing_newlines(mut s: String) -> String {
    s.truncate(s.trim_end_matches(['\n', '\r']).len());
    s
}

#[cfg(feature = "office")]
impl EpubExtractor {
    /// Render a spine document once.
    fn render_spine_document(
        document: &content::EpubSpineDocument,
        xhtml: &str,
        config: &ExtractionConfig,
    ) -> RenderedSpineDocument {
        let mut warnings = Vec::new();
        let html_options = super::html::apply_content_filter_to_html_options(
            config.html_options.clone(),
            config.content_filter.as_ref(),
        );

        let (content_fragment, content_fully_converted) = match Self::convert_chapter(xhtml, config, html_options) {
            Ok((converted, conversion_warnings)) => {
                crate::extraction::html::push_conversion_warnings(
                    &mut warnings,
                    "epub",
                    &format!("XHTML conversion of spine item '{}'", document.file_path),
                    &conversion_warnings,
                );
                (trim_trailing_newlines(converted), true)
            }
            Err(err) => {
                warnings.push(ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("epub"),
                    message: std::borrow::Cow::Owned(format!(
                        "XHTML conversion failed for spine item '{}': {}",
                        document.file_path, err
                    )),
                });
                (String::new(), false)
            }
        };

        RenderedSpineDocument {
            content_fragment,
            content_fully_converted,
            warnings,
        }
    }

    /// The chapter as Markdown, Djot or plain text, with MathML written as LaTeX in Markdown. The
    /// LaTeX pass only improves the Markdown, so its failure falls back to the plain pass. The
    /// pass that converts the chapter also validates its inline images, so their warnings do not
    /// cost a second parse.
    fn convert_chapter(
        xhtml: &str,
        config: &ExtractionConfig,
        html_options: Option<html_to_markdown_rs::ConversionOptions>,
    ) -> Result<(String, Vec<html_to_markdown_rs::ProcessingWarning>)> {
        let latex = super::html::convert_html_to_markdown_with_latex_math(xhtml, config, html_options.as_ref(), true)
            .unwrap_or_else(|err| {
                tracing::debug!(error = %err, "MathML LaTeX pass failed; keeping the flattened equations");
                None
            });
        if let Some(converted) = latex {
            return Ok((converted.markdown, converted.warnings));
        }
        let (converted, _, warnings) = crate::extraction::html::convert_html_to_text_checking_images(
            xhtml,
            html_options,
            Some(config.output_format.clone()),
        )?;
        // A serialized MathML comment in the chapter would reach the output as text. Only the plain
        // pass is stripped here: run over written equations, the strip can unescape a tag.
        let converted = super::html::MATHML_COMMENT_RE.replace_all(&converted, "").into_owned();
        Ok((converted, warnings))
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
        let mut pre_rendered_fragments = Vec::new();
        let mut all_converted_successfully = wants_markup;
        let mut warnings: Vec<ProcessingWarning> = Vec::new();

        if let Some(cover_path) = cover_image_path
            && !Self::spine_references_asset(spine_documents, cover_path)
        {
            let mut buf = Vec::new();
            if keep_image_bytes {
                let read = package.read_member_within(cover_path, MAX_EPUB_MEMBER_SIZE);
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
                let rendered = Self::render_spine_document(spine_doc, sanitized, config);
                warnings.extend(rendered.warnings);
                if rendered.content_fully_converted {
                    pre_rendered_fragments.push(rendered.content_fragment);
                } else {
                    all_converted_successfully = false;
                }
            }

            let _ = budget.account_text(sanitized.len());

            if extract_text_from_xhtml_budgeted(sanitized, budget).is_empty() && !content::has_image_markup(sanitized) {
                continue;
            }

            let default_limits = SecurityLimits::default();
            let (chapter_structure, cell_marks) =
                crate::extraction::html::structure::build_document_structure_with_cells(
                    sanitized,
                    config.security_limits.as_ref().unwrap_or(&default_limits),
                    config.runtime.cancel_token.as_ref(),
                );

            if chapter_structure.nodes.is_empty() {
                let chapter_title =
                    extract_title_from_xhtml(sanitized).unwrap_or_else(|| format!("Chapter {}", index + 1));
                builder.push_heading(1, &chapter_title, None, None);

                let text = extract_text_from_xhtml_budgeted(sanitized, budget);
                for paragraph in text.split("\n\n") {
                    let trimmed = paragraph.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    // MathML subtrees are converted to LaTeX and isolated as their
                    // own `$$...$$` block by `content::render_math_element`; route
                    // those through `push_formula` instead of `push_paragraph`. ~keep
                    if let Some(latex) = trimmed.strip_prefix("$$").and_then(|rest| rest.strip_suffix("$$")) {
                        builder.push_formula(latex, None, None);
                    } else {
                        builder.push_paragraph(trimmed, vec![], None, None);
                    }
                }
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
                            if first_heading_idx.is_none() {
                                first_heading_idx = Some(idx);
                            }
                            collect_annotation_uris(&node.annotations, text, &mut builder);
                        }
                        NodeContent::Paragraph { text } => {
                            builder.push_paragraph(text, node.annotations.clone(), None, None);
                            collect_annotation_uris(&node.annotations, text, &mut builder);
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
                            builder.push_list_item(text, ordered, node.annotations.clone(), None, None);
                            collect_annotation_uris(&node.annotations, text, &mut builder);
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
                            if let Some(img_src) = src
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
                                    let read = package.read_member_within(&resolved.path, MAX_EPUB_MEMBER_SIZE);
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

                            if let Some((data, format)) = image_data {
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
                                    source_path: None,
                                    image_kind: None,
                                    kind_confidence: None,
                                    cluster_id: None,
                                    caption: None,
                                    qr_codes: Vec::new(),
                                };
                                builder.push_image(description.as_deref(), image, None, None);
                            } else {
                                let text_val = description.as_deref().unwrap_or("");
                                let elem =
                                    InternalElement::text(ElementKind::Image { image_index: u32::MAX }, text_val, 0);
                                builder.push_element(elem);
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
                        NodeContent::RawBlock { format, content } => {
                            builder.push_raw_block(format, content, None);
                        }
                        _ => {}
                    }
                }

                for (_, container) in open_containers.into_iter().rev() {
                    container.close(&mut builder);
                }

                let _ = first_heading_idx;
            }
        }

        let mut doc = builder.build();
        doc.processing_warnings.extend(warnings);
        unpad_tables_over_limit(&mut doc, padded_tables, config);

        if all_converted_successfully && !pre_rendered_fragments.is_empty() {
            let mut combined = join_fragments_trimming_line_ends(pre_rendered_fragments);
            let trimmed_len = combined.trim_end().len();
            if trimmed_len > 0 {
                combined.truncate(trimmed_len);
                combined.push('\n');
            }

            doc.pre_rendered_content = Some(combined);
            // Deliberately not `OutputFormat::DocTags => "doctags"`: `combined` came from
            // `convert_html_to_markdown_with_metadata` (`convert_html_to_markdown_text` for Markdown
            // with MathML), which has no DocTags mode and falls back to Markdown-flavored text for it
            // (`extraction::html::converter::map_output_format`).
            // Tagging that text "doctags" would make `derive_extraction_result`'s DocTags arm
            // take it verbatim instead of rendering the (correctly structured) element tree
            // via `render_doctags`. Falling through to "plain" here is intentional: it makes
            // the tag mismatch so the DocTags arm always renders from `doc.elements` instead. ~keep
            let format_name = match config.output_format {
                OutputFormat::Markdown => "markdown",
                OutputFormat::Djot => "djot",
                _ => "plain",
            };
            doc.metadata.output_format = Some(format_name.to_string());
        }

        Ok(doc)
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
    let Err(error) = crate::extractors::security::enforce_table_cell_limit(doc, limits) else {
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

/// The fragments joined by blank lines with each line's trailing whitespace dropped, written once
/// into one buffer while the fragments are freed as they are copied. Line ends are written as `\n`.
#[cfg(feature = "office")]
fn join_fragments_trimming_line_ends(fragments: Vec<String>) -> String {
    let mut combined = String::with_capacity(fragments.iter().map(|fragment| fragment.len() + 2).sum());
    // Whitespace seen since the last non-blank character of the line: written only if text follows.
    let mut pending = String::new();
    let mut write = |piece: &str, combined: &mut String| {
        for ch in piece.chars() {
            if ch == '\n' {
                pending.clear();
                combined.push('\n');
            } else if ch.is_whitespace() {
                pending.push(ch);
            } else {
                combined.push_str(&pending);
                pending.clear();
                combined.push(ch);
            }
        }
    };
    for (index, fragment) in fragments.into_iter().enumerate() {
        if index > 0 {
            write("\n\n", &mut combined);
        }
        write(&fragment, &mut combined);
    }
    combined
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
fn extract_epub_sync(content: &[u8], mime_type: &str, config: &ExtractionConfig) -> Result<InternalDocument> {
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
    let opf_path = parse_container_xml(&container_xml)?;

    let manifest_dir = if let Some(last_slash) = opf_path.rfind('/') {
        opf_path[..last_slash].to_string()
    } else {
        String::new()
    };

    let opf_xml = read_file_from_zip(&mut zip_package, &opf_path)?;
    let (package, mut processing_warnings) = parse_opf(&opf_xml, &manifest_dir, &mut budget)?;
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
            Ok(xml) => encrypted_members = parse_encrypted_members(&xml),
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
    )?;
    processing_warnings.append(&mut body_warnings);

    let metadata_map: AHashMap<Cow<'static, str>, serde_json::Value> = additional_metadata
        .into_iter()
        .map(|(k, v)| (Cow::Owned(k), v))
        .collect();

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

    let output_format = doc.metadata.output_format.take();
    let creators = package.metadata.creators;
    let subjects = package.metadata.subjects;
    doc.metadata = Metadata {
        title: package.metadata.title,
        authors: (!creators.is_empty()).then_some(creators),
        keywords: (!subjects.is_empty()).then_some(subjects),
        language: package.metadata.language,
        format: Some(epub_format_metadata),
        additional: metadata_map,
        output_format,
        ..Default::default()
    };
    if let Some(date) = &package.metadata.date {
        crate::extractors::frontmatter_utils::set_created_date(&mut doc.metadata, date);
    }
    crate::extractors::markdown_utils::classify_images(&mut doc.images, config);
    if config.runs_ocr_on_embedded_images() && !doc.images.is_empty() {
        doc.pre_rendered_content = None;
        doc.metadata.output_format = None;
    }

    tracing::debug!(
        element_count = doc.elements.len(),
        format = "epub",
        "extraction complete"
    );
    Ok(doc)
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
        crate::core::io::extract_bytes_offloaded(content, mime_type, config, extract_epub_sync).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::core::io::extract_shared_offloaded(content, mime_type, config, extract_epub_sync).await
    }

    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    async fn extract_path(
        &self,
        path: &std::path::Path,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        crate::core::io::extract_path_blocking(path, mime_type, config, extract_epub_sync).await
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
mod part_limit_tests {
    use super::*;
    use crate::extraction::package::test_support::{pad_member, tight_limits};
    use std::io::Write;

    fn epub_with_cover_and_inline_image() -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, contents) in [
            (
                "META-INF/container.xml",
                r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
            ),
            (
                "OEBPS/content.opf",
                r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Stock</dc:title></metadata><manifest><item id="c1" href="chapter.xhtml" media-type="application/xhtml+xml"/><item id="p1" href="label.png" media-type="image/png"/><item id="p2" href="cover.png" media-type="image/png" properties="cover-image"/></manifest><spine><itemref idref="c1"/></spine></package>"#,
            ),
            (
                "OEBPS/chapter.xhtml",
                r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Stock list</p><img src="label.png"/></body></html>"#,
            ),
            ("OEBPS/label.png", "label"),
            ("OEBPS/cover.png", "cover"),
        ] {
            writer.start_file(name, options).expect("start member");
            writer.write_all(contents.as_bytes()).expect("write member");
        }
        writer.finish().expect("finish archive").into_inner()
    }

    #[test]
    fn an_oversized_chapter_or_image_is_a_security_error() {
        let epub = epub_with_cover_and_inline_image();
        let config = ExtractionConfig {
            images: Some(crate::core::config::ImageExtractionConfig {
                extract_images: true,
                ..Default::default()
            }),
            security_limits: Some(tight_limits()),
            ..Default::default()
        };
        let extract = |data: &[u8]| extract_epub_sync(data, "application/epub+zip", &config);
        let intact = extract(&epub).expect("the book reads under the limit");
        assert_eq!(intact.images.len(), 2);

        for part in ["OEBPS/chapter.xhtml", "OEBPS/label.png", "OEBPS/cover.png"] {
            let result = extract(&pad_member(&epub, part));
            assert!(
                matches!(result, Err(crate::XbergError::Security { .. })),
                "{part}: {:?}",
                result.map(|document| document.elements.len())
            );
        }
    }
}

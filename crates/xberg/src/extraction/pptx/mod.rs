//! PowerPoint presentation extraction functions.
//!
//! This module provides PowerPoint (PPTX) file parsing by directly reading the Office Open XML
//! format. It extracts text content, slide structure, images, and presentation metadata.
//!
//! # Attribution
//!
//! This code is based on the [pptx-to-md](https://github.com/nilskruthoff/pptx-parser) library
//! by Nils Kruthoff, licensed under MIT OR Apache-2.0. The original code has been vendored and
//! adapted to integrate with Xberg's architecture. See ATTRIBUTIONS.md for full license text.
//!
//! # Features
//!
//! - **Slide extraction**: Reads all slides from presentation
//! - **Text formatting**: Preserves bold, italic, underline formatting as Markdown
//! - **Image extraction**: Optionally extracts embedded images with metadata
//! - **Office metadata**: Extracts core properties, custom properties (when `office` feature enabled)
//! - **Structure preservation**: Maintains heading hierarchy and list structure
//!
//! # Supported Formats
//!
//! - `.pptx` - PowerPoint Presentation
//! - `.pptm` - PowerPoint Macro-Enabled Presentation
//! - `.ppsx` - PowerPoint Slide Show
//!
//! # Example
//!
//! ```ignore
//! use xberg::extraction::pptx::{extract_pptx_from_path, PptxExtractionOptions};
//!
//! # fn example() -> xberg::Result<()> {
//! let result = extract_pptx_from_path("presentation.pptx", &PptxExtractionOptions::default())?;
//!
//! println!("Slide count: {}", result.slide_count);
//! println!("Image count: {}", result.image_count);
//! println!("Content:\n{}", result.content);
//! # Ok(())
//! # }
//! ```

mod comments;
mod container;
mod content_builder;
mod elements;
mod embeddings;
mod image_handling;
mod metadata;
mod parser;
mod slide_order;

use crate::core::diagnostics::push_warning;
use crate::error::Result;
use crate::types::extraction::BoundingBox;
use crate::types::revisions::RevisionAnchor;
use crate::types::{ExtractedImage, PptxExtractionResult, ProcessingWarning};

use container::{PptxContainer, SlideIterator};
use content_builder::ContentBuilder;
use elements::{ParserConfig, Run, SlideElement, reading_order};
use image_handling::detect_image_format;
use metadata::{drop_skipped_slide_titles, extract_all_notes, extract_metadata, extract_section_names};

/// Options for PPTX content extraction.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct PptxExtractionOptions {
    /// Whether to extract embedded images.
    pub extract_images: bool,
    /// Optional page configuration for boundary tracking.
    pub page_config: Option<crate::core::config::PageConfig>,
    /// Whether to output plain text (no markdown).
    pub plain: bool,
    /// Whether to emit `![alt](target)` references in markdown output.
    pub inject_placeholders: bool,
    /// Security limits applied at container open: entry count
    /// (`max_files_in_archive`), aggregate uncompressed size (`max_archive_size`),
    /// and compression ratio (`max_compression_ratio`), from
    /// `ExtractionConfig.security_limits`. Defaults to `SecurityLimits::default()`
    /// when unset.
    pub security_limits: crate::security::SecurityLimits,
    /// Maximum number of slides the presentation may contain, from
    /// `ExtractionConfig.security_limits.max_pages` (#1451). `None` (the
    /// default) means unlimited.
    pub max_pages: Option<usize>,
    /// Whether to read slides the slide show skips. A skipped slide's text, notes,
    /// images and comments are all left out.
    pub include_hidden_text: bool,
    /// Whether to read slide comments.
    pub include_comments: bool,
}

/// Crate-internal PPTX extraction output.
///
/// `slide_contents` keeps archive-derived slide numbers and structural image
/// identity alongside rendered non-image content. The public result remains
/// unchanged while the internal extractor avoids parsing user-authored text as
/// image provenance. ~keep
pub(crate) struct PptxInternalExtraction {
    pub(crate) result: PptxExtractionResult,
    pub(crate) slide_contents: Vec<PptxInternalSlide>,
    /// `(latex, is_display)` for every math run, in slide order. The text
    /// flattens a math run into its LaTeX, which cannot be told apart from
    /// author text that holds the same characters.
    pub(crate) formulas: Vec<(String, bool)>,
    /// Whether the text is plain. Plain text holds the bare LaTeX of a math
    /// run; markdown text holds `$$latex$$` or `$latex$`.
    pub(crate) plain_output: bool,
    /// Numbers of the hidden slides left out of the extraction, ascending.
    pub(crate) skipped_slides: Vec<u32>,
    /// The embedding parts only the skipped slides reach, lowercased. `None` when a skipped
    /// slide's relationships cannot be followed.
    pub(crate) skipped_embeddings: Option<std::collections::HashSet<String>>,
}

pub(crate) struct PptxInternalSlide {
    pub(crate) slide_number: u32,
    pub(crate) elements: Vec<PptxInternalSlideElement>,
}

/// One paragraph of a list shape.
pub(crate) struct PptxListLine {
    pub(crate) text: String,
    /// Whether the list item is numbered; `None` for a paragraph that is not a list item.
    pub(crate) ordered: Option<bool>,
}

pub(crate) enum PptxInternalSlideElement {
    /// The slide's title placeholder, including authored line breaks.
    Title(String),
    /// One source paragraph, including authored line breaks.
    Paragraph(String),
    /// Flattened chart or diagram text; each non-blank line is a paragraph.
    Text(String),
    /// The paragraphs of one list shape.
    List(Vec<PptxListLine>),
    Table {
        cells: Vec<Vec<String>>,
        /// The source declares the first row the header row.
        first_row_is_header: bool,
    },
    Image {
        alt_text: String,
        target: String,
        image_index: Option<u32>,
    },
    /// A picture that gets no placeholder. Its position keeps the place for the OCR text
    /// of the picture `image_index`; with no element there, no later step can show it. ~keep
    ImageOcrTextAnchor { image_index: u32 },
}

impl Default for PptxExtractionOptions {
    fn default() -> Self {
        Self {
            extract_images: true,
            page_config: None,
            plain: false,
            inject_placeholders: true,
            security_limits: crate::security::SecurityLimits::default(),
            max_pages: crate::security::SecurityLimits::default().max_pages,
            include_hidden_text: true,
            include_comments: true,
        }
    }
}

/// Reject a presentation whose slide count exceeds `options.max_pages` before any
/// per-slide work (text rendering, chart/diagram resolution, image lookup) begins
/// (#1451).
///
/// Unlike PDF, where the page count needs a fallback parser because some
/// documents defeat the primary one (see `extractors::pdf::enforce_page_limit`),
/// a PPTX's slide count has no such failure mode here: `PptxContainer::open`/
/// `from_bytes` already resolve `slide_paths` (the slide list of
/// `ppt/presentation.xml`, falling back to the file numbers of the slide parts, see
/// [`slide_order`]) before this function ever runs, so the count is exact by the
/// time it is checked.
fn enforce_slide_limit(slide_count: usize, max_pages: Option<usize>) -> Result<()> {
    Ok(crate::security::enforce_page_count(slide_count, max_pages)?)
}

/// Join a paragraph's runs. Text runs are contiguous, so `<a:t>Sum</a:t><a:t>mary</a:t>`
/// reads "Summary"; a math run carries no source whitespace, so it gets a space on each
/// side that does not already have one. Neighbouring text runs that render alike are joined
/// before `extract` sees them, so a bold word split across language runs renders as one
/// `**Summary**`, not `**Sum****mary**`.
fn join_runs_with_spacing(runs: &[Run], extract: impl Fn(&Run) -> String) -> String {
    let mut result = String::new();
    let mut previous_is_math = false;
    let mut start = 0;
    while start < runs.len() {
        let mut end = start + 1;
        while end < runs.len() && renders_alike(&runs[start], &runs[end]) {
            end += 1;
        }
        let merged;
        let run = if end - start == 1 {
            &runs[start]
        } else {
            merged = Run {
                text: runs[start..end].iter().map(|run| run.text.as_str()).collect(),
                formatting: runs[start].formatting.clone(),
                hyperlink_id: runs[start].hyperlink_id.clone(),
                math_latex: None,
            };
            &merged
        };
        start = end;
        let text = extract(run);
        let is_math = run.math_latex.is_some();
        if (is_math || previous_is_math) && !result.is_empty() && !text.is_empty() {
            let ends_ws = result.ends_with(|c: char| c.is_whitespace());
            let starts_ws = text.starts_with(|c: char| c.is_whitespace());
            if !ends_ws && !starts_ws {
                result.push(' ');
            }
        }
        if !text.is_empty() {
            result.push_str(&text);
            previous_is_math = is_math;
        }
    }
    result
}

/// Whether two text runs carry the same markers and link, so their text renders as one run.
fn renders_alike(one: &Run, other: &Run) -> bool {
    let (a, b) = (&one.formatting, &other.formatting);
    one.math_latex.is_none()
        && other.math_latex.is_none()
        && one.hyperlink_id == other.hyperlink_id
        && (a.bold, a.italic, a.underlined, a.strikethrough) == (b.bold, b.italic, b.underlined, b.strikethrough)
}

/// Extract PPTX content from a file path.
///
/// # Arguments
///
/// * `path` - Path to the PPTX file
/// * `options` - Extraction options controlling image extraction, formatting, etc.
///
/// # Returns
///
/// The public extraction result plus archive-derived per-slide content used
/// internally to assign trustworthy page metadata.
///
/// The result's `content` is empty unless `options.page_config` is set: the document
/// builder reads `slide_contents`, and `page_contents` is the only other consumer of the
/// per-slide markdown.
pub(crate) fn extract_pptx_from_path_for_document(
    path: &str,
    options: &PptxExtractionOptions,
    warnings: &mut Vec<ProcessingWarning>,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<PptxInternalExtraction> {
    let container = PptxContainer::open(path, &options.security_limits)?;
    extract_pptx_from_container(container, options, warnings, false, cancel)
}

/// Extract PPTX content from a byte buffer.
///
/// # Arguments
///
/// * `data` - Raw PPTX file bytes
/// * `options` - Extraction options controlling image extraction, formatting, etc.
///
/// # Returns
///
/// A `PptxExtractionResult` containing extracted content, metadata, and images.
#[cfg(test)]
pub(crate) fn extract_pptx_from_bytes(
    data: &[u8],
    options: &PptxExtractionOptions,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<PptxExtractionResult> {
    Ok(extract_pptx_from_bytes_with_slide_contents(data, options, warnings)?.result)
}

#[cfg(test)]
pub(crate) fn extract_pptx_from_bytes_with_slide_contents(
    data: &[u8],
    options: &PptxExtractionOptions,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<PptxInternalExtraction> {
    let container = PptxContainer::from_bytes(data, &options.security_limits)?;
    extract_pptx_from_container(container, options, warnings, true, None)
}

/// Like [`extract_pptx_from_bytes_with_slide_contents`], but skips rendering the whole-deck
/// markdown when no page tracking asks for it (see [`extract_pptx_from_path_for_document`]).
pub(crate) fn extract_pptx_from_bytes_for_document(
    data: &[u8],
    options: &PptxExtractionOptions,
    warnings: &mut Vec<ProcessingWarning>,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<PptxInternalExtraction> {
    let container = PptxContainer::from_bytes(data, &options.security_limits)?;
    extract_pptx_from_container(container, options, warnings, false, cancel)
}

fn ordered_slide_images(slide: &elements::Slide) -> Vec<(&elements::ImageReference, &elements::ElementPosition)> {
    reading_order(&slide.elements)
        .into_iter()
        .filter_map(|idx| match &slide.elements[idx] {
            SlideElement::Image(image, position) => Some((image, position)),
            _ => None,
        })
        .collect()
}

/// Read one slide's referenced images (by relationship ID, not iteration
/// position -- see #91) and append each as an `ExtractedImage`. A reference
/// the image map has no bytes for is skipped with a `ProcessingWarning`,
/// rather than aborting the slide. ~keep
fn extract_slide_images<R: std::io::Read + std::io::Seek>(
    slide: &elements::Slide,
    iterator: &mut SlideIterator<R>,
    extracted_images: &mut Vec<ExtractedImage>,
    limits: &crate::security::SecurityLimits,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<Vec<Option<u32>>> {
    let image_data = iterator.get_slide_images(slide)?;

    let image_elements = ordered_slide_images(slide);
    let mut image_indices = Vec::with_capacity(image_elements.len());

    // Keep image indices in Slide::to_markdown's stable visual order. ~keep
    for (img_ref, pos) in image_elements {
        let Some(data) = image_data.get(&img_ref.id) else {
            image_indices.push(None);
            push_warning(
                warnings,
                "pptx",
                format!(
                    "Image '{}' referenced on slide {} could not be read; it was not extracted",
                    img_ref.id, slide.slide_number
                ),
            );
            continue;
        };

        let format = detect_image_format(data);
        let image_index = extracted_images.len();
        image_indices.push(Some(image_index as u32));

        let width = if pos.cx > 0 { Some((pos.cx / 9525) as u32) } else { None };
        let height = if pos.cy > 0 { Some((pos.cy / 9525) as u32) } else { None };
        let description = img_ref.description.clone();
        let bbox = position_to_bbox(pos);

        let (image_kind, kind_confidence) =
            crate::extraction::image_kind::classify_extracted(data, format.as_ref(), width, height, limits);

        extracted_images.push(ExtractedImage {
            data: data.clone(),
            format,
            image_index: image_index as u32,
            page_number: Some(slide.slide_number),
            width,
            height,
            colorspace: None,
            bits_per_component: None,
            is_mask: false,
            description,
            ocr_result: None,
            bounding_box: bbox,
            source_path: None,
            image_kind: Some(image_kind),
            kind_confidence: Some(kind_confidence),
            cluster_id: None,
            caption: None,
            qr_codes: Vec::new(),
        });
    }

    Ok(image_indices)
}

/// Mark each tracked page as non-blank when an extracted image landed on it,
/// then build the final `PageStructure` from the boundaries/page-contents
/// `ContentBuilder::build` produced (both `None` when page tracking was never
/// configured).
fn build_page_structure(
    slide_count: usize,
    boundaries: Option<Vec<crate::types::PageBoundary>>,
    mut page_contents: Option<Vec<crate::types::PageContent>>,
    extracted_images: &[ExtractedImage],
) -> (
    Option<Vec<crate::types::PageContent>>,
    Option<crate::types::PageStructure>,
) {
    if let Some(ref mut pcs) = page_contents {
        for pc in pcs.iter_mut() {
            if extracted_images
                .iter()
                .any(|img| img.page_number == Some(pc.page_number))
            {
                pc.is_blank = Some(false);
            }
        }
    }

    let page_structure = boundaries.as_ref().map(|bounds| crate::types::PageStructure {
        total_count: slide_count as u32,
        unit_type: crate::types::PageUnitType::Slide,
        boundaries: bounds.clone(),
        pages: page_contents.as_ref().map_or_else(Vec::new, |pcs| {
            pcs.iter()
                .map(|pc| crate::types::PageInfo {
                    number: pc.page_number,
                    title: None,
                    dimensions: None,
                    image_count: None,
                    table_count: None,
                    hidden: None,
                    is_blank: pc.is_blank,
                    has_vector_graphics: false,
                })
                .collect()
        }),
    });

    (page_contents, page_structure)
}

/// Per-presentation accumulators threaded across every slide, plus the
/// read-only context (notes, section names, parser/page config) one slide's
/// processing needs. Bundled so [`process_one_slide`] stays under the
/// parameter-count limit; this type has no callers outside this module.
struct SlideProcessingContext<'a> {
    notes: &'a std::collections::HashMap<u32, String>,
    section_names: &'a std::collections::HashMap<u32, String>,
    config: &'a ParserConfig,
    page_config: Option<&'a crate::core::config::PageConfig>,
    render_content: bool,
    content_builder: &'a mut ContentBuilder,
    slide_contents: &'a mut Vec<PptxInternalSlide>,
    collected_hyperlinks: &'a mut Vec<(String, Option<String>)>,
    collected_formulas: &'a mut Vec<(String, bool)>,
    extracted_images: &'a mut Vec<ExtractedImage>,
    security_limits: &'a crate::security::SecurityLimits,
    total_image_count: &'a mut usize,
    total_table_count: &'a mut usize,
}

/// Render and record a single slide, exactly as
/// `extract_pptx_from_container`'s loop body did inline before this was
/// split out.
fn process_one_slide<R: std::io::Read + std::io::Seek>(
    slide: elements::Slide,
    iterator: &mut SlideIterator<R>,
    ctx: &mut SlideProcessingContext,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<()> {
    let byte_start = if ctx.page_config.is_some() {
        ctx.content_builder.start_slide(slide.slide_number)
    } else {
        0
    };

    let slide_content = if ctx.render_content {
        let rendered = slide.to_markdown(ctx.config);
        ctx.content_builder.add_text(&rendered);
        rendered
    } else {
        String::new()
    };

    let slide_notes = ctx.notes.get(&slide.slide_number).cloned();
    if ctx.render_content
        && let Some(ref note_text) = slide_notes
    {
        ctx.content_builder.add_notes(note_text);
    }

    let image_indices = if ctx.config.extract_images {
        extract_slide_images(&slide, iterator, ctx.extracted_images, ctx.security_limits, warnings)?
    } else {
        Vec::new()
    };
    // Speaker notes reach `pages[].speaker_notes` through `content_builder`, never the slide's
    // elements: an element would need its text sniffed to be told apart from authored slide text.
    let internal_elements = slide.to_internal_elements(ctx.config, &image_indices);
    ctx.slide_contents.push(PptxInternalSlide {
        slide_number: slide.slide_number,
        elements: internal_elements,
    });

    let slide_section = ctx.section_names.get(&slide.slide_number).cloned();

    if ctx.page_config.is_some() {
        ctx.content_builder.end_slide(
            slide.slide_number,
            byte_start,
            slide_content,
            slide_notes,
            slide_section,
        );
    }

    collect_slide_hyperlinks(&slide, ctx.collected_hyperlinks);
    collect_slide_formulas(&slide, ctx.collected_formulas);

    *ctx.total_image_count += slide.image_count();
    *ctx.total_table_count += slide.table_count();
    Ok(())
}

/// Parser config plus every non-slide part read from a PPTX container: core/app/custom
/// metadata, speaker notes (by slide path), section names (by slide path), and comments.
type PptxContainerMetadata = (
    ParserConfig,
    crate::types::metadata::PptxMetadata,
    std::collections::HashMap<String, String>,
    std::collections::HashMap<u32, String>,
    std::collections::HashMap<u32, String>,
    Option<Vec<crate::types::revisions::DocumentRevision>>,
);

/// Resolve the parser config and read every non-slide part of the container:
/// core/app/custom metadata, speaker notes, section names, and comments.
fn gather_pptx_container_metadata<R: std::io::Read + std::io::Seek>(
    container: &mut PptxContainer<R>,
    options: &PptxExtractionOptions,
    warnings: &mut Vec<ProcessingWarning>,
) -> Result<PptxContainerMetadata> {
    let config = ParserConfig {
        extract_images: options.extract_images,
        plain: options.plain,
        inject_placeholders: options.inject_placeholders,
        ..Default::default()
    };

    let (metadata, office_metadata) = extract_metadata(&mut container.package, warnings)?;
    let notes = extract_all_notes(container, warnings)?;
    let section_names = extract_section_names(container)?;

    let revisions = if options.include_comments {
        let slide_paths_for_comments = container.slide_paths().to_vec();
        comments::extract_comments(container, &slide_paths_for_comments, warnings)?
    } else {
        None
    };

    Ok((config, metadata, office_metadata, notes, section_names, revisions))
}

fn extract_pptx_from_container<R: std::io::Read + std::io::Seek>(
    mut container: PptxContainer<R>,
    options: &PptxExtractionOptions,
    warnings: &mut Vec<ProcessingWarning>,
    render_content: bool,
    cancel: Option<&crate::cancellation::CancellationToken>,
) -> Result<PptxInternalExtraction> {
    enforce_slide_limit(container.slide_paths().len(), options.max_pages)?;
    for message in container.take_slide_order_warnings() {
        push_warning(warnings, "pptx", message);
    }

    let page_config = options.page_config.as_ref();

    let (config, mut metadata, mut office_metadata, notes, section_names, mut revisions) =
        gather_pptx_container_metadata(&mut container, options, warnings)?;

    let mut iterator = SlideIterator::new(container);
    let slide_count = iterator.slide_count();

    let estimated_capacity = if render_content || page_config.is_some() {
        slide_count.saturating_mul(1000).max(8192)
    } else {
        0
    };
    let mut content_builder = ContentBuilder::with_page_config(estimated_capacity, page_config.cloned(), options.plain);

    let mut total_image_count = 0;
    let mut total_table_count = 0;
    let mut slide_contents = Vec::with_capacity(slide_count);
    let mut extracted_images = Vec::new();
    let mut collected_hyperlinks: Vec<(String, Option<String>)> = Vec::new();
    let mut collected_formulas: Vec<(String, bool)> = Vec::new();

    let mut ctx = SlideProcessingContext {
        notes: &notes,
        section_names: &section_names,
        config: &config,
        page_config,
        render_content: render_content || page_config.is_some(),
        content_builder: &mut content_builder,
        slide_contents: &mut slide_contents,
        collected_hyperlinks: &mut collected_hyperlinks,
        collected_formulas: &mut collected_formulas,
        extracted_images: &mut extracted_images,
        security_limits: &options.security_limits,
        total_image_count: &mut total_image_count,
        total_table_count: &mut total_table_count,
    };
    let mut skipped_slides = Vec::new();
    while let Some(slide) = iterator.next_slide(warnings)? {
        crate::cancellation::check_stopped(cancel)?;
        if slide.hidden && !options.include_hidden_text {
            skipped_slides.push(slide.slide_number);
            continue;
        }
        process_one_slide(slide, &mut iterator, &mut ctx, warnings)?;
    }

    let (content, boundaries, page_contents) = content_builder.build();
    let (page_contents, page_structure) =
        build_page_structure(slide_count, boundaries, page_contents, &extracted_images);

    let skipped_embeddings = if skipped_slides.is_empty() {
        Some(Default::default())
    } else {
        drop_skipped_slide_titles(&mut metadata, &mut office_metadata, &skipped_slides, slide_count);
        embeddings::skipped_slide_embeddings(iterator.container_mut(), &skipped_slides)
    };

    // Comments are read before the slides say which of them are hidden.
    if let Some(revisions) = revisions.as_mut() {
        revisions.retain(|revision| {
            !matches!(
                revision.anchor,
                Some(RevisionAnchor::Slide { index }) if skipped_slides.binary_search(&(index as u32 + 1)).is_ok()
            )
        });
    }

    Ok(PptxInternalExtraction {
        result: PptxExtractionResult {
            content,
            metadata,
            slide_count,
            image_count: total_image_count,
            table_count: total_table_count,
            images: extracted_images,
            page_structure,
            page_contents,
            hyperlinks: collected_hyperlinks.into_iter().map(Into::into).collect(),
            office_metadata,
            revisions,
        },
        slide_contents,
        formulas: collected_formulas,
        plain_output: options.plain,
        skipped_slides,
        skipped_embeddings,
    })
}

/// Convert an `ElementPosition` with dimensions to a `BoundingBox`.
///
/// EMU coordinates are converted to points (1 inch = 914400 EMU = 72 pt).
fn position_to_bbox(pos: &elements::ElementPosition) -> Option<BoundingBox> {
    if pos.x == 0 && pos.y == 0 && pos.cx == 0 && pos.cy == 0 {
        return None;
    }
    const EMU_PER_PT: f64 = 914_400.0 / 72.0;
    Some(BoundingBox {
        x0: pos.x as f64 / EMU_PER_PT,
        y0: pos.y as f64 / EMU_PER_PT,
        x1: (pos.x + pos.cx) as f64 / EMU_PER_PT,
        y1: (pos.y + pos.cy) as f64 / EMU_PER_PT,
    })
}

/// Collect hyperlinks from all runs in a slide by resolving `hlinkClick` rIds
/// against the slide's hyperlink relationships.
fn collect_slide_hyperlinks(slide: &elements::Slide, out: &mut Vec<(String, Option<String>)>) {
    let mut visit_runs = |runs: &[Run]| {
        for run in runs {
            if let Some(ref hlink_id) = run.hyperlink_id
                && let Some(href) = slide.hyperlinks.iter().find(|h| h.id == *hlink_id)
            {
                let label = if run.text.trim().is_empty() {
                    None
                } else {
                    Some(run.text.trim().to_string())
                };
                out.push((href.url.clone(), label));
            }
        }
    };

    for elem in &slide.elements {
        match elem {
            SlideElement::Text(text, _) => visit_runs(&text.runs),
            SlideElement::List(list, _) => {
                for item in &list.items {
                    visit_runs(&item.runs);
                }
            }
            SlideElement::Table(table, _) => {
                for row in &table.rows {
                    for cell in &row.cells {
                        visit_runs(&cell.runs);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The LaTeX and display flag of every math run that carries content.
///
/// One place decides what counts as a math run, for both the text path and the
/// slide structure path.
fn runs_math(runs: &[Run]) -> impl Iterator<Item = &(String, bool)> {
    runs.iter()
        .filter_map(|run| run.math_latex.as_ref())
        .filter(|(latex, _)| !latex.is_empty())
}

/// Collect the LaTeX of every math run in a slide's text and list shapes.
///
/// Table cells are left out on purpose. Their math is inline content of a grid
/// cell: lifting it into a formula element would either empty the cell or
/// repeat the equation next to the table. The markdown extractor keeps inline
/// math inside a table cell for the same reason.
fn collect_slide_formulas(slide: &elements::Slide, out: &mut Vec<(String, bool)>) {
    let mut visit_runs = |runs: &[Run]| out.extend(runs_math(runs).cloned());

    for elem in &slide.elements {
        match elem {
            SlideElement::Text(text, _) => visit_runs(&text.runs),
            SlideElement::List(list, _) => {
                for item in &list.items {
                    visit_runs(&item.runs);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;

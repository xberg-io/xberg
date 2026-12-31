//! Core PDF extraction functionality.
//!
//! Handles document loading, text extraction, metadata parsing, and table detection.

use crate::Result;
use crate::core::config::{ExtractionConfig, OutputFormat};
use crate::types::{PageBoundary, PageContent, PdfAnnotation};

#[cfg(feature = "layout-detection")]
#[path = "extraction/layout_region_text.rs"]
mod layout_region_text;

#[cfg(test)]
#[path = "extraction/native_table_metadata_tests.rs"]
mod native_table_metadata_tests;

#[cfg(all(test, feature = "ocr", feature = "tokio-runtime"))]
#[path = "extraction/image_anchor_tests.rs"]
mod image_anchor_tests;

mod native_tables;

const NATIVE_TABLE_TRACE_TARGET: &str = module_path!();

use super::page_model::NativeExtraction;
use crate::types::Table;

/// Pages the outline detector flagged, split by how OCR reads them.
#[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
#[derive(Default)]
pub(crate) struct OutlinedPages {
    /// The pages that only the measure of uncovered marks adds.
    pub(crate) uncovered: Vec<u32>,
    /// The added pages that paint a part of their text: OCR reads them without their native glyphs. A page
    /// that paints none has no ink to leave out, and its hidden layer is judged by its words. ~keep
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
    pub(crate) textless: Vec<u32>,
    /// The number of pages that the measure of uncovered marks left out because of the time limit.
    #[cfg_attr(not(all(feature = "ocr", not(target_arch = "wasm32"))), allow(dead_code))]
    pub(crate) unchecked: usize,
    /// A little real text sits on the page; the OCR read must keep every native line.
    pub(crate) sparse_body: Vec<u32>,
    /// Only margin text sits on the page; OCR reads it like any failing page.
    pub(crate) margin_only: Vec<u32>,
    /// The margin-only pages that went to OCR: the OCR read of each keeps its native band lines.
    pub(crate) band_kept: Vec<u32>,
    /// The original lines still visible on a page whose other margin text is covered.
    #[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
    pub(crate) visible_margin_layers: ahash::AHashMap<u32, String>,
    /// The margin-only pages whose whole text layer paints nothing over a picture of prose: the hidden-layer
    /// probe judges each of them before the band rule.
    #[cfg_attr(not(ocr_native), allow(dead_code))]
    pub(crate) hidden_layer: Vec<u32>,
    /// The added pages that the read left out, because they need more render work than the limit allows.
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(dead_code))]
    pub(crate) stopped: Vec<u32>,
    /// Pages whose text layer is longer than the thin-layer limit, paints nothing over a picture of prose, and
    /// holds text: only the hidden-layer probe judges them, never the band rule.
    #[cfg_attr(not(ocr_native), allow(dead_code))]
    pub(crate) long_hidden_layer: Vec<u32>,
    /// Pages whose painted native text leaves no visible glyph ink because later paint covers it, while
    /// the page shows prose as outlines or strokes: OCR reads the visible page and no route keeps the
    /// covered layer. ~keep
    #[cfg_attr(not(all(feature = "ocr", not(target_arch = "wasm32"))), allow(dead_code))]
    pub(crate) covered_layer: Vec<u32>,
}

impl OutlinedPages {
    /// Whether the detector flagged any page.
    #[cfg_attr(not(feature = "ocr-pipeline"), allow(dead_code))]
    pub(crate) fn has_pages(&self) -> bool {
        !(self.sparse_body.is_empty()
            && self.margin_only.is_empty()
            && self.long_hidden_layer.is_empty()
            && self.covered_layer.is_empty())
    }

    /// Takes `pages` out of every list, so that each later step sees them as pages never added.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub(crate) fn leave_out(&mut self, pages: &[u32]) {
        for list in [
            &mut self.uncovered,
            &mut self.textless,
            &mut self.sparse_body,
            &mut self.margin_only,
            &mut self.band_kept,
            &mut self.hidden_layer,
        ] {
            list.retain(|page| !pages.contains(page));
        }
        self.stopped.extend(pages);
    }
}

#[derive(Clone)]
pub(crate) struct AnnotationTextFallback {
    native_pages: Vec<String>,
    annotation_pages: Vec<Vec<String>>,
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
impl AnnotationTextFallback {
    pub(super) fn from_annotation_pages(annotation_pages: Vec<Vec<String>>) -> Self {
        Self {
            native_pages: Vec::new(),
            annotation_pages,
        }
    }
}

pub(crate) struct AnnotationFallbackTarget<'a> {
    pub(crate) text: &'a mut String,
    pub(crate) page_contents: &'a mut Option<Vec<PageContent>>,
    pub(crate) boundaries: &'a mut Option<Vec<PageBoundary>>,
    pub(crate) pdf_metadata: &'a mut crate::pdf::metadata::PdfExtractionMetadata,
    pub(crate) page_config: Option<&'a crate::core::config::PageConfig>,
}

#[derive(Default)]
struct NativeTableMetadata {
    ruled: bool,
    /// The table is already complete (a rejoined ruled band) and must not be
    /// sent through the wrapped-row stitcher. ~keep
    complete_table: bool,
    grid: Option<crate::types::TableGrid>,
    scripts: Option<crate::pdf::native::table::scripts::TableScripts>,
    complete_leading_header: bool,
    source_members: Option<crate::pdf::native::table::source_members::TableSources>,
    /// A closed box formed a cell of the table. ~keep
    closed_box: bool,
}

impl NativeTableMetadata {
    fn retain_column_labels(&self, table: &mut Table) {
        if table.columns.is_none()
            && self.complete_leading_header
            && self
                .grid
                .as_ref()
                .is_some_and(|grid| crate::types::tables::native_grid_matches_table(table, grid))
            && let Some(labels) = table.cells.first()
            && labels.iter().all(|label| !label.trim().is_empty())
        {
            table.columns = Some(labels.clone());
        }
    }
}

struct NativeHierarchySegments {
    pages: Vec<crate::pdf::native::hierarchy::script_evidence::NativePageSegments>,
    used_structure_tree: bool,
}

type TableExtractionResult = (
    Vec<Table>,
    Vec<NativeTableMetadata>,
    Option<NativeHierarchySegments>,
    Vec<crate::types::ProcessingWarning>,
);

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn anchor_images_as_ocr_text(document: &mut crate::types::internal::InternalDocument) {
    for element in &mut document.elements {
        if let crate::types::internal::ElementKind::Image { image_index } = element.kind {
            *element = crate::types::internal::InternalElement::image_ocr_text_anchor(image_index, element.page);
        }
    }
}

fn attach_native_table_grids(
    document: &mut crate::types::internal::InternalDocument,
    tables: &[Table],
    grids: &[NativeTableMetadata],
) -> Result<()> {
    let sidecars: Vec<_> = tables
        .iter()
        .zip(grids)
        .filter_map(|(table, metadata)| {
            metadata
                .grid
                .as_ref()
                .map(|grid| crate::pdf::structure::table_grid::TableGridSidecar {
                    table: table.clone(),
                    grid: grid.clone(),
                })
        })
        .collect();
    crate::pdf::structure::table_grid::attach_ruled_table_grids(document, &sidecars)
        .map_err(|error| crate::XbergError::parsing(format!("Failed to retain native table geometry: {error}")))?;
    for element in &document.elements {
        let crate::types::internal::ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        let index = table_index as usize;
        let Some((table, metadata)) = tables.get(index).zip(grids.get(index)) else {
            continue;
        };
        if let Some(scripts) = &metadata.scripts
            && scripts.cells == table.cells
            && let Some(current) = document.tables.get_mut(index)
            && current.cells == scripts.cells
        {
            current.cell_annotations.clone_from(&scripts.annotations);
        }
    }
    Ok(())
}

fn retain_headerless_financial_tables(
    tables: &mut [Table],
    metadata: &[NativeTableMetadata],
    financial_rows: &crate::pdf::native::text::NativeFinancialRows,
    document: Option<&mut crate::types::internal::InternalDocument>,
) {
    use crate::types::internal::ElementKind;

    if financial_rows.is_empty() {
        return;
    }
    let mut page_counts = ahash::AHashMap::<u32, usize>::new();
    for table in tables
        .iter()
        .filter(|table| financial_rows.contains_key(&table.page_number))
    {
        *page_counts.entry(table.page_number).or_default() += 1;
    }
    let mut proven = ahash::AHashMap::new();
    for (table, metadata) in tables.iter_mut().zip(metadata) {
        if page_counts.get(&table.page_number) == Some(&1)
            && financial_rows.get(&table.page_number) == Some(&table.cells)
            && table.columns.is_none()
            && !metadata.complete_leading_header
            && !crate::pdf::table_reconstruct::first_row_heads_the_values_below(&table.cells)
            && metadata
                .grid
                .as_ref()
                .is_none_or(|grid| grid.cells.iter().all(|cell| !cell.is_header))
        {
            table.has_header = false;
            proven.insert(table.page_number, table);
        }
    }
    let Some(document) = document else {
        return;
    };
    for element in &document.elements {
        let ElementKind::Table { table_index } = element.kind else {
            continue;
        };
        let Some(table) = document.tables.get_mut(table_index as usize) else {
            continue;
        };
        if let Some(source) = proven.get(&table.page_number)
            && table.cells == source.cells
            && table.bounding_box == source.bounding_box
            && table.columns.is_none()
        {
            table.has_header = false;
        }
    }
}

#[cfg(feature = "layout-detection")]
fn effective_layout_acceleration<'a>(
    config: &'a ExtractionConfig,
    acceleration_override: Option<&'a crate::core::config::acceleration::AccelerationConfig>,
) -> Option<&'a crate::core::config::acceleration::AccelerationConfig> {
    acceleration_override.or_else(|| config.resolved_layout_acceleration())
}

/// Whether the PDF pipeline must retain the full native hierarchy/geometry pass
/// rather than take the cheaper flat-text path.
///
/// A `Custom` name counts only when it names a built-in renderer that prints this structure.
/// Any other `Custom(_)` is deliberately excluded: `OutputFormat::from_str` never rejects an
/// unknown string (any typo becomes `Custom(other)`), so treating every `Custom`
/// value as structure-hungry ran the full hierarchy pass — `extract_all_segments`
/// plus `extract_document_structure_from_segments`, including k-means heading
/// clustering — for a typo'd or unregistered format, only to discard the result
/// and fall back to plain text. The engine now rejects such a name before extraction, so that
/// fallback (`core/pipeline/format.rs`'s `renderer_fallback_to_plain`) is left for a renderer
/// that is unregistered after the check, or a direct derivation call. `DocTags` is a real,
/// always-registered built-in renderer that needs the same geometry and headings
/// as Markdown/Djot/HTML, so it gets its own explicit arm instead. So do the
/// built-in binary formats, DOCX and PDF, which are built from the Markdown rendering.
///
/// `include_document_structure` triggers it directly (GH#1668): a caller who set
/// only that flag, with `output_format` left at its `Plain` default, used to get
/// `flat_pdf_document`'s paragraph-only elements. `include_document_structure`
/// then dutifully built a structure tree from them, correctly, since the tree
/// builder is not what was broken -- it had nothing but paragraphs to build
/// from. `counts.tables` looked unaffected because it reads `doc.tables`
/// directly, never the element tree, so the document looked like it knew about
/// its own tables while the structure asking for them came back flat.
fn needs_structured_extraction(
    hierarchy_enabled: bool,
    exposes_document_elements: bool,
    plugins: &crate::plugins::set::PluginSet,
    output_format: &OutputFormat,
    ocr_inline_images: bool,
    content_filter_configured: bool,
) -> bool {
    hierarchy_enabled
        || exposes_document_elements
        || matches!(
            output_format,
            OutputFormat::Markdown | OutputFormat::Djot | OutputFormat::Html | OutputFormat::DocTags
        )
        || matches!(output_format, OutputFormat::Custom(name) if crate::plugins::registry::renders_structure(plugins, name))
        || ocr_inline_images
        || content_filter_configured
}

/// Whether the result exposes the document's elements, as the structure tree or as the
/// element-based result. A flat document holds paragraphs only, so either one needs the
/// structured pass whatever the output format.
fn exposes_document_elements(config: &ExtractionConfig) -> bool {
    config.include_document_structure || config.result_format == crate::types::ResultFormat::ElementBased
}

fn hierarchy_cluster_count(config: &ExtractionConfig) -> usize {
    config
        .pdf_options
        .as_ref()
        .and_then(|options| options.hierarchy.as_ref())
        .map_or_else(
            || crate::core::config::HierarchyConfig::default().k_clusters,
            |hierarchy| hierarchy.k_clusters,
        )
}

/// Whether OCR is the ONLY reason image bytes were requested for this document at all (GH#1732).
///
/// When true, a full-page image on a page that already has native text can skip its decode
/// entirely: `should_skip_pdf_image_ocr` (`core/pipeline/mod.rs`) will exclude it from OCR, and
/// `drop_ocr_only_images` (same file) will then drop it from the result, unread. Mirrors
/// `should_retain_images_after_ocr` (same file) -- `wants_own_bytes_in_result`,
/// `ocr_inline_images`, `pdf_options.extract_images` and `images.include_page_rasters` are exactly
/// the ways that function's WRITE gate can keep an image alive after OCR. ~keep
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn only_reason_images_were_requested_is_ocr(config: &ExtractionConfig, ocr_inline_images: bool) -> bool {
    config.runs_ocr_on_embedded_images()
        && !config.wants_own_bytes_in_result()
        && !ocr_inline_images
        && !config.images.as_ref().is_some_and(|images| images.include_page_rasters)
        && !config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.extract_images)
}

/// What an image element of a PDF document stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageAnchor {
    /// The document gets no image elements.
    None,
    /// The placeholder of the picture, with its OCR text where a renderer adds it.
    Placeholder,
    /// The OCR text of the picture only: an anchor that renders as nothing by itself.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    OcrTextOnly,
}

/// The one answer to "does this PDF document get image elements, and for what".
///
/// A picture that is sent to OCR needs an element whether or not the caller wants a
/// placeholder: the element is the only anchor for the recognized text (GH#2068). Both
/// sites that make image elements call this; neither derives it again. ~keep
pub(super) fn image_anchor(config: &ExtractionConfig) -> ImageAnchor {
    let extract_images = config.images.as_ref().is_some_and(|images| images.extract_images)
        || config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.extract_images);
    if extract_images && config.images.as_ref().is_some_and(|images| images.inject_placeholders) {
        return ImageAnchor::Placeholder;
    }
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    if config.runs_ocr_on_embedded_images() {
        return ImageAnchor::OcrTextOnly;
    }
    ImageAnchor::None
}

/// Report a table-extraction failure that took out a whole detector pass, not just one page.
///
/// The per-page warnings in `pdf::native::table` cannot cover these: a stage that fails or
/// panics outright returns no pages at all, so its own warnings never reach the caller and
/// the document comes back with an empty `tables` list indistinguishable from a PDF that
/// genuinely has none. ~keep
///
/// Module-scoped (rather than nested inside `extract_all_from_native_document`) so
/// `mod tests` below can exercise its message format directly — see
/// `table_stage_failure_warning_formats_the_message_it_promises`.
fn table_stage_failure_warning(stage: &str, error: &impl std::fmt::Display) -> crate::types::ProcessingWarning {
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_tables"),
        message: std::borrow::Cow::Owned(format!(
            "{stage} table extraction failed for the document: {error}; \
             tables from this pass were skipped"
        )),
    }
}

/// The warning for pages whose content could not be read in full, naming them (1-indexed).
#[cfg(feature = "pdf")]
fn unreadable_pages_warning(pages: &[usize]) -> Option<crate::types::ProcessingWarning> {
    if pages.is_empty() {
        return None;
    }
    let names: Vec<String> = pages.iter().map(|page| (page + 1).to_string()).collect();
    Some(crate::core::diagnostics::warning(
        "pdf_unreadable_pages",
        format!(
            "Could not read all the content of page(s) {}; their text may be missing or incomplete",
            crate::core::diagnostics::format_entry_list(&names)
        ),
    ))
}

#[cfg(feature = "pdf")]
/// The warning for white text dropped where no painted content lies under it, naming each page
/// (1-indexed) with the spans it lost. `None` when nothing was dropped.
fn dropped_white_text_warning(dropped: &[(usize, usize)]) -> Option<crate::types::ProcessingWarning> {
    if dropped.is_empty() {
        return None;
    }
    let total: usize = dropped.iter().map(|&(_, spans)| spans).sum();
    let pages = dropped
        .iter()
        .map(|&(page_index, spans)| format!("{} ({spans})", page_index + 1))
        .collect::<Vec<_>>()
        .join(", ");
    Some(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_white_text"),
        message: std::borrow::Cow::Owned(format!(
            "Dropped {total} white text span(s) that sit on no painted content, by page (spans): {pages}. \
             Set pdf_options.keep_white_text to keep them."
        )),
    })
}

fn extract_annotations_with_empty_body_fallback(
    doc: &mut crate::pdf::native::NativeDocument,
    requested: bool,
    native_text: &str,
    page_contents: Option<&[PageContent]>,
    boundaries: Option<&[PageBoundary]>,
) -> (
    Option<Vec<PdfAnnotation>>,
    Option<AnnotationTextFallback>,
    Vec<crate::types::ProcessingWarning>,
) {
    let _span = tracing::debug_span!(target: "xberg::pdf", "xberg.pdf.annotations", requested).entered();
    if requested {
        let (annotations, warnings) = crate::pdf::native::annotations::extract_annotations(doc);
        return ((!annotations.is_empty()).then_some(annotations), None, warnings);
    }

    let page_count = match doc.doc.page_count() {
        Ok(page_count) => page_count,
        Err(error) => {
            return (
                None,
                None,
                vec![crate::pdf::native::annotations::page_count_failure_warning(&error)],
            );
        }
    };
    let native_pages = native_page_texts(native_text, page_contents, boundaries, page_count);
    if native_pages.len() != page_count {
        return (None, None, Vec::new());
    }
    let eligible_pages: Vec<bool> = native_pages.iter().map(|page| page.trim().is_empty()).collect();
    if !eligible_pages.iter().any(|eligible| *eligible) {
        return (None, None, Vec::new());
    }
    let (annotations, mut warnings) =
        crate::pdf::native::annotations::extract_visible_free_text_annotations(doc, &eligible_pages);
    let (annotation_pages, recovered_count) = annotation_text_by_page(&annotations, page_count);
    if recovered_count > 0 {
        warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("pdf_annotations"),
            message: std::borrow::Cow::Owned(format!(
                "native PDF page text was empty; recovered {} text-bearing annotation(s) as document content",
                recovered_count
            )),
        });
    }

    let fallback = (recovered_count > 0).then(|| AnnotationTextFallback {
        native_pages: native_pages.into_iter().map(str::to_owned).collect(),
        annotation_pages,
    });
    (None, fallback, warnings)
}

fn page_has_usable_native_text(text: &str) -> bool {
    !crate::extraction::blank_detection::is_page_text_blank(text)
        && !text
            .chars()
            .all(|character| character.is_whitespace() || super::unmapped_glyphs::is_lost_glyph(character))
}

struct PageTextLayerSignals<'a> {
    forced_pages: &'a [u32],
    scanned_pages: &'a [u32],
    fabricated_text_pages: &'a [u32],
    #[cfg(feature = "ocr-pipeline")]
    implausible_text_pages: &'a [u32],
    #[cfg(feature = "ocr-pipeline")]
    plausible_pages: &'a std::collections::HashSet<u32>,
    #[cfg(feature = "ocr-pipeline")]
    thresholds: &'a crate::core::config::OcrQualityThresholds,
}

/// Whether a page's native text layer is usable for applying the embedded-image policy.
///
/// Requires explicit scan-grading metadata (fail closed when metadata extraction skipped the
/// scan pass), excludes scanned/fabricated/implausible and forced-OCR pages, and in OCR-capable
/// builds requires the same per-page quality and language-plausibility verdicts the OCR gate
/// uses. A page with too little prose for a verdict is treated conservatively as not usable.
fn page_has_usable_text_layer(page_number: u32, text: &str, signals: &PageTextLayerSignals<'_>) -> bool {
    if signals.forced_pages.contains(&page_number)
        || signals.scanned_pages.contains(&page_number)
        || signals.fabricated_text_pages.contains(&page_number)
    {
        return false;
    }
    #[cfg(feature = "ocr-pipeline")]
    if signals.implausible_text_pages.contains(&page_number)
        || !signals.plausible_pages.contains(&page_number)
        || super::ocr::evaluate_native_text_for_ocr(text, Some(1), signals.thresholds).fallback
    {
        return false;
    }
    page_has_usable_native_text(text)
}

/// Build the per-page text-layer image policy actions for this extraction.
///
/// Uses the same per-page native text, scan grading, OCR quality gate and language-plausibility
/// signals the OCR routing uses. Returns an empty map when the policy cannot be scoped to pages
/// or when grading metadata is unavailable, leaving the existing extraction behavior untouched.
/// Forced-OCR pages (whole-document or listed pages) are never touched by the policy.
fn text_layer_image_actions_for(
    config: &ExtractionConfig,
    native_text: &str,
    page_contents: Option<&[PageContent]>,
    boundaries: Option<&[PageBoundary]>,
    page_count: Option<usize>,
    pdf_metadata: &crate::pdf::metadata::PdfExtractionMetadata,
    #[cfg(feature = "ocr-pipeline")] plausibility_scan: Option<&crate::extractors::pdf::ocr::PlausibilityScan>,
) -> crate::pdf::native::images::TextLayerImageActions {
    use crate::core::config::TextLayerImagePolicy;
    use crate::pdf::native::images::{TextLayerImageAction, TextLayerImageActions};

    let Some(images) = config.images.as_ref() else {
        return TextLayerImageActions::new();
    };
    let policy = images.text_layer_image_policy;
    if policy == TextLayerImagePolicy::Extract || config.ocr_mode.forces_all() {
        return TextLayerImageActions::new();
    }
    let Some(page_count) = page_count.filter(|&count| count > 0) else {
        return TextLayerImageActions::new();
    };
    let page_texts = native_page_texts(native_text, page_contents, boundaries, page_count);
    if page_texts.len() != page_count {
        return TextLayerImageActions::new();
    }
    let specific = &pdf_metadata.pdf_specific;
    let Some(scanned_pages) = specific.scanned_pages.as_deref() else {
        return TextLayerImageActions::new();
    };
    let Some(fabricated_text_pages) = specific.fabricated_text_pages.as_deref() else {
        return TextLayerImageActions::new();
    };
    if specific.scanned_confidence.is_none() {
        return TextLayerImageActions::new();
    }
    #[cfg(feature = "ocr-pipeline")]
    let thresholds = config.ocr_or_default().effective_thresholds();
    #[cfg(feature = "ocr-pipeline")]
    let (implausible_text_pages, plausible_pages) = {
        let Some(implausible_text_pages) = specific.implausible_text_pages.as_deref() else {
            return TextLayerImageActions::new();
        };
        let Some(plausibility_scan) = plausibility_scan else {
            return TextLayerImageActions::new();
        };
        if !thresholds.enable_plausibility_ocr_routing {
            return TextLayerImageActions::new();
        }
        let plausible_pages: std::collections::HashSet<u32> = plausibility_scan.plausible.iter().copied().collect();
        (implausible_text_pages, plausible_pages)
    };
    let forced_pages = config.ocr_mode.forced_pages().unwrap_or(&[]);
    let action = match policy {
        TextLayerImagePolicy::Extract => return TextLayerImageActions::new(),
        TextLayerImagePolicy::Skip => TextLayerImageAction::Skip,
        TextLayerImagePolicy::Downscale => {
            TextLayerImageAction::Downscale(images.effective_text_layer_max_image_dimension())
        }
    };
    let signals = PageTextLayerSignals {
        forced_pages,
        scanned_pages,
        fabricated_text_pages,
        #[cfg(feature = "ocr-pipeline")]
        implausible_text_pages,
        #[cfg(feature = "ocr-pipeline")]
        plausible_pages: &plausible_pages,
        #[cfg(feature = "ocr-pipeline")]
        thresholds: &thresholds,
    };
    page_texts
        .into_iter()
        .enumerate()
        .filter_map(|(index, text)| {
            let page_number = index as u32 + 1;
            page_has_usable_text_layer(page_number, text, &signals).then_some((page_number, action))
        })
        .collect()
}

fn text_layer_image_policy_warning(
    policy: crate::core::config::TextLayerImagePolicy,
    actions: &crate::pdf::native::images::TextLayerImageActions,
    max_image_dimension: u32,
) -> crate::types::ProcessingWarning {
    const MAX_LISTED_PAGES: usize = 10;

    let mut pages: Vec<u32> = actions.keys().copied().collect();
    pages.sort_unstable();
    let total = pages.len();
    let listed = pages
        .iter()
        .take(MAX_LISTED_PAGES)
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let pages = if total > MAX_LISTED_PAGES {
        format!("{listed}, and {} more ({total} total)", total - MAX_LISTED_PAGES)
    } else {
        listed
    };
    let detail = match policy {
        crate::core::config::TextLayerImagePolicy::Skip => {
            "embedded images, their placeholders and their image OCR are skipped".to_string()
        }
        crate::core::config::TextLayerImagePolicy::Downscale => {
            format!("embedded images are downscaled to fit {max_image_dimension} px")
        }
        crate::core::config::TextLayerImagePolicy::Extract => "embedded images are extracted as configured".to_string(),
    };
    crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("pdf_images"),
        message: std::borrow::Cow::Owned(format!(
            "Applied images.text_layer_image_policy to page(s) {pages} with a usable native text layer: {detail}. \
             Scanned pages and page rasters are unaffected."
        )),
    }
}

fn native_page_texts<'a>(
    native_text: &'a str,
    page_contents: Option<&'a [PageContent]>,
    boundaries: Option<&[PageBoundary]>,
    page_count: usize,
) -> Vec<&'a str> {
    if let Some(pages) = page_contents.filter(|pages| pages.len() == page_count) {
        return pages.iter().map(|page| page.content.as_str()).collect();
    }
    if let Some(boundaries) = boundaries.filter(|boundaries| boundaries.len() == page_count) {
        return boundaries
            .iter()
            .map(|boundary| {
                native_text
                    .get(boundary.byte_start..boundary.byte_end)
                    .unwrap_or_default()
            })
            .collect();
    }
    if native_text.trim().is_empty() {
        return vec![""; page_count];
    }
    vec![native_text]
}

fn annotation_text_by_page(annotations: &[PdfAnnotation], page_count: usize) -> (Vec<Vec<String>>, usize) {
    let mut pages = vec![Vec::new(); page_count];
    let mut recovered_count = 0;
    for annotation in annotations {
        let Some(content) = annotation
            .content
            .as_deref()
            .map(str::trim)
            .filter(|content| !content.is_empty())
        else {
            continue;
        };
        let Some(page) = annotation
            .page_number
            .checked_sub(1)
            .and_then(|page| pages.get_mut(page as usize))
        else {
            continue;
        };
        page.push(content.to_string());
        recovered_count += 1;
    }
    (pages, recovered_count)
}

pub(crate) fn apply_annotation_text_fallback(
    fallback: &AnnotationTextFallback,
    ocr_page_texts: Option<&[String]>,
    ocr_results: Option<&ahash::AHashMap<u32, String>>,
    full_ocr: bool,
    target: AnnotationFallbackTarget<'_>,
) {
    let mut native_pages = fallback.native_pages.clone();
    let single_string_ocr = native_pages.len() > 1 && ocr_page_texts.is_some_and(|pages| pages.len() == 1);
    if full_ocr && single_string_ocr {
        let authoritative_text = ocr_page_texts
            .and_then(|pages| pages.first())
            .cloned()
            .unwrap_or_else(|| target.text.clone());
        native_pages.fill(String::new());
        if let Some(first_page) = native_pages.first_mut() {
            *first_page = authoritative_text;
        }
    } else if full_ocr {
        if let Some(ocr_pages) = ocr_page_texts.filter(|pages| pages.len() == native_pages.len()) {
            native_pages.clone_from_slice(ocr_pages);
        } else {
            let authoritative_text = target.text.clone();
            native_pages.fill(String::new());
            if let Some(first_page) = native_pages.first_mut() {
                *first_page = authoritative_text;
            }
        }
    } else if let Some(ocr_results) = ocr_results {
        for (page_number, content) in ocr_results {
            if let Some(page) = page_number
                .checked_sub(1)
                .and_then(|page| native_pages.get_mut(page as usize))
            {
                page.clone_from(content);
            }
        }
    }
    for (page, annotations) in native_pages.iter_mut().zip(&fallback.annotation_pages) {
        for annotation in annotations {
            if page_has_exact_text_block(page, annotation) {
                continue;
            }
            if !page.is_empty() {
                page.push('\n');
            }
            page.push_str(annotation);
        }
    }

    if let Some(pages) = target.page_contents.as_mut() {
        for page in pages.iter_mut() {
            if let Some(content) = native_pages.get(page.page_number.saturating_sub(1) as usize) {
                page.content.clone_from(content);
                // The native copy keeps its lost-glyph markers so the document text can count them;
                // a U+FFFD in an OCR read is that read's own character.
                if !full_ocr && !ocr_results.is_some_and(|results| results.contains_key(&page.page_number)) {
                    super::unmapped_glyphs::strip_text(&mut page.content, None, &[]);
                }
                page.is_blank = Some(crate::extraction::blank_detection::is_page_text_blank(&page.content));
            }
        }
    }

    let (rebuilt_text, rebuilt_boundaries) = join_pages_with_boundaries(&native_pages, target.page_config);
    *target.text = rebuilt_text;
    if target.boundaries.is_some() || target.page_contents.is_some() || target.pdf_metadata.page_structure.is_some() {
        *target.boundaries = Some(rebuilt_boundaries.clone());
    }
    if let Some(page_structure) = target.pdf_metadata.page_structure.as_mut() {
        page_structure.boundaries = rebuilt_boundaries;
        for page in &mut page_structure.pages {
            page.is_blank = native_pages
                .get(page.number.saturating_sub(1) as usize)
                .map(|content| crate::extraction::blank_detection::is_page_text_blank(content));
        }
    }
}

fn page_has_exact_text_block(page: &str, annotation: &str) -> bool {
    let annotation_lines: Vec<_> = annotation.trim().lines().map(str::trim).collect();
    if annotation_lines.is_empty() {
        return false;
    }

    let page_lines: Vec<_> = page.lines().map(str::trim).collect();
    page_lines
        .windows(annotation_lines.len())
        .any(|lines| lines == annotation_lines)
}

pub(crate) fn append_annotation_fallback_elements(
    fallback: &AnnotationTextFallback,
    document: &mut crate::types::internal::InternalDocument,
) {
    for (page_index, annotations) in fallback.annotation_pages.iter().enumerate() {
        for annotation in annotations {
            if document.elements.iter().any(|element| {
                element.page == Some(page_index as u32 + 1) && page_has_exact_text_block(&element.text, annotation)
            }) {
                continue;
            }
            document.push_element(
                crate::types::internal::InternalElement::text(
                    crate::types::internal::ElementKind::Paragraph,
                    annotation,
                    0,
                )
                .with_page(page_index as u32 + 1),
            );
        }
    }
}

#[cfg(test)]
fn retain_segments_inside_page_margins(
    segments: &mut Vec<crate::pdf::hierarchy::SegmentData>,
    page_bottom: f32,
    page_top: f32,
    margins: crate::pdf::native::text::PageMarginFractions,
) {
    segments.retain(|segment| {
        crate::pdf::native::text::baseline_is_inside_page_margins(segment.baseline_y, page_bottom, page_top, margins)
    });
}

fn cut_short_by_time_limit(config: &ExtractionConfig) -> bool {
    config
        .runtime
        .cancel_token
        .as_ref()
        .is_some_and(crate::cancellation::CancellationToken::cut_short_by_time_limit)
}

pub(super) fn map_native_text_error(error: crate::pdf::error::PdfError) -> crate::XbergError {
    match error {
        crate::pdf::error::PdfError::Cancelled => crate::XbergError::Cancelled,
        // A malformed document is reported as itself, with the typed error as the source. ~keep
        error @ crate::pdf::error::PdfError::InvalidPdf(_) => error.into(),
        error => crate::XbergError::Parsing {
            message: format!("xberg_native_pdf text extraction failed: {error}"),
            source: None,
        },
    }
}

#[cfg(feature = "layout-detection")]
pub(super) struct NativeLayoutInput<'a> {
    pub(super) hints: Option<&'a [Vec<crate::pdf::structure::types::LayoutHint>]>,
    pub(super) images: Option<&'a [std::sync::Arc<image::RgbImage>]>,
    pub(super) results: Option<&'a [crate::pdf::structure::types::PageLayoutResult]>,
    pub(super) acceleration: Option<&'a crate::core::config::acceleration::AccelerationConfig>,
    pub(super) region_text: Option<&'a crate::core::layout_pages::RegionTextLayout>,
}

/// Extract text, metadata, tables, and annotations from a PDF document using the xberg_native_pdf backend.
///
/// Accepts an authenticated `NativeDocument`, then delegates to each native extraction module.
/// The return type is [`NativeExtraction`] so callers can switch transparently between
/// backends.
///
/// # Notes
///
/// - With the `layout-detection` feature, layout images, per-page layout results, the configured
///   table model and table-overlap preference, and the resolved layout acceleration are threaded
///   into `SegmentStructureConfig`; layout hints additionally drive reading-order reordering.
/// - When output format is Markdown/Djot/HTML, the native hierarchy module extracts font
///   metrics and feeds them into the backend-agnostic structure pipeline for heading detection.
pub(crate) fn extract_all_from_native_document(
    doc: &mut crate::pdf::native::NativeDocument,
    config: &ExtractionConfig,
    outline_entries: &[crate::pdf::bookmarks::PdfOutlineEntry],
    truncated: bool,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    gap: &mut crate::extraction::image_ocr::pdf_gap::Published,
    #[cfg(feature = "layout-detection")] layout: NativeLayoutInput<'_>,
) -> Result<NativeExtraction> {
    #[cfg(feature = "layout-detection")]
    let layout_hints = layout.hints;
    #[cfg(not(feature = "layout-detection"))]
    let layout_hints = None::<&[Vec<crate::pdf::structure::types::LayoutHint>]>;
    let _span = tracing::debug_span!("extract_xberg_native_pdf").entered();
    let _reading_orders = crate::pdf::native::hierarchy::ReadingOrderMemoScope::begin(doc.doc.source_bytes().len());
    let margins = crate::pdf::native::text::PageMarginFractions::from_extraction_config(Some(config));
    let artifacts =
        crate::pdf::native::hierarchy::ArtifactRetention::from_content_filter(config.content_filter.as_ref());
    let NativeTextPlan {
        original_config,
        tracked_config,
        page_structure_was_implicitly_tracked,
        hierarchy_enabled,
        text_layer_image_policy_enabled,
        geometry_enabled,
        #[cfg(feature = "plan-regions")]
        plan_region_settings,
        #[cfg(feature = "plan-regions")]
        extract_vector_geometry,
    } = native_text_plan(config);
    let text_config = tracked_config.as_ref().unwrap_or(original_config);

    let ocr_inline_images = super::inline_image_ocr_enabled(config);
    let needs_structured = needs_structured_extraction(
        hierarchy_enabled,
        exposes_document_elements(config),
        config.plugins(),
        &config.output_format,
        ocr_inline_images,
        config.content_filter.is_some(),
    );
    if needs_structured && !config.ocr_mode.forces_all() {
        // The structure pass reads every page again in preserved script geometry; the text pass's
        // content run of each page then serves that read too. ~keep
        doc.doc.expect_preserved_script_geometry();
    }

    #[cfg_attr(not(feature = "layout-detection"), allow(unused_mut))]
    let (mut native_text, mut boundaries, mut page_contents, mut pdf_metadata, text_evidence) =
        crate::pdf::native::text::extract_text_and_metadata(doc, Some(text_config)).map_err(map_native_text_error)?;

    // The time limit cut the text loop short: what the limit leaves is the grace period to return the
    // pages already read, which the stages below (each re-reads every page) would outlast. They only
    // decorate those pages, so they are skipped. ~keep
    let cut_short = cut_short_by_time_limit(config);
    let mut extraction_warnings: Vec<crate::types::ProcessingWarning> = text_evidence.warnings;
    // Only the stages this run asked for are named in the warning.
    let mut skipped_stages: Vec<&'static str> = Vec::new();
    if cut_short {
        skipped_stages.push("scan grading");
    }

    #[cfg(feature = "layout-detection")]
    if cut_short && config.pdf_options.as_ref().is_some_and(|opts| opts.reading_order) && layout_hints.is_some() {
        skipped_stages.push("reading-order reordering");
    }
    #[cfg(feature = "layout-detection")]
    if !cut_short
        && config.pdf_options.as_ref().is_some_and(|opts| opts.reading_order)
        && let Some(hints) = layout_hints
    {
        match apply_reading_order_reordering(
            doc,
            &native_text,
            hints,
            config.pages.as_ref(),
            margins,
            layout.region_text,
            Some(config),
        ) {
            Ok((reordered, reordered_boundaries, reordered_per_page)) => {
                native_text = reordered;
                // Reordering rebuilds the text, so boundaries computed against
                // the original extraction order no longer index it. ~keep
                if !reordered_boundaries.is_empty() {
                    if let Some(ref mut page_structure) = pdf_metadata.page_structure {
                        page_structure.boundaries = reordered_boundaries.clone();
                    }
                    if boundaries.is_some() {
                        boundaries = Some(reordered_boundaries);
                    }
                }
                apply_reordered_text_to_page_contents(&mut page_contents, reordered_per_page);
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "reading-order reordering failed; using native text extraction order"
                );
                extraction_warnings.push(crate::types::ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("pdf_reading_order"),
                    message: std::borrow::Cow::Owned(format!(
                        "reading-order reordering failed: {e}; the native text extraction order was kept"
                    )),
                });
            }
        }
    }
    #[cfg(not(feature = "layout-detection"))]
    let _ = layout_hints;

    let NativeTablePass {
        mut tables,
        native_table_grids,
        mut extracted_hierarchy_segments,
        allow_single_column,
        cut_short,
        needs_structured,
    } = extract_native_table_pass(
        doc,
        config,
        artifacts,
        cut_short,
        needs_structured,
        &mut skipped_stages,
        &mut extraction_warnings,
    );

    let (annotations, annotation_text_fallback, annotation_warnings) = extract_annotations_with_empty_body_fallback(
        doc,
        config
            .pdf_options
            .as_ref()
            .is_some_and(|options| options.extract_annotations),
        &native_text,
        page_contents.as_deref(),
        boundaries.as_deref(),
    );
    extraction_warnings.extend(annotation_warnings);
    if page_structure_was_implicitly_tracked {
        pdf_metadata.page_structure = None;
    }

    let images_extraction_enabled =
        config.needs_image_data() || config.pdf_options.as_ref().map(|p| p.extract_images).unwrap_or(false);

    let (images, image_positions) = extract_native_images(NativeImageInput {
        doc,
        config,
        truncated,
        cut_short,
        images_extraction_enabled,
        ocr_inline_images,
        text_layer_image_policy_enabled,
        native_text: &native_text,
        page_contents: page_contents.as_deref(),
        boundaries: boundaries.as_deref(),
        pdf_metadata: &mut pdf_metadata,
        extraction_warnings: &mut extraction_warnings,
        skipped_stages: &mut skipped_stages,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        gap,
    })?;
    if config.runtime.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
        return Err(crate::error::XbergError::Cancelled);
    }

    let pdf_page_coordinate_frames = native_page_coordinate_frames(doc);
    let ruled_count = native_table_grids.iter().take_while(|metadata| metadata.ruled).count();
    let complete_table_mask: Vec<bool> = native_table_grids
        .iter()
        .map(|metadata| metadata.complete_table)
        .collect();
    let closed_box_mask: Vec<bool> = native_table_grids.iter().map(|metadata| metadata.closed_box).collect();
    let verified_schemas = crate::pdf::native::table::repeated_schema_header::verify(&doc.doc, &tables, ruled_count);
    let NativeStructureOutput {
        document: pre_rendered_doc,
        footer_folios,
        cut_short,
    } = build_native_structure(NativeStructureInput {
        doc,
        config,
        outline_entries,
        artifacts,
        margins,
        needs_structured,
        cut_short,
        skipped_stages: &mut skipped_stages,
        extraction_warnings: &mut extraction_warnings,
        tables: &mut tables,
        native_table_grids: &native_table_grids,
        extracted_hierarchy_segments: &mut extracted_hierarchy_segments,
        ruled_count,
        complete_table_mask: &complete_table_mask,
        closed_box_mask: &closed_box_mask,
        verified_schemas: &verified_schemas,
        financial_rows: &text_evidence.financial_rows,
        images_extraction_enabled,
        images: images.as_deref(),
        image_positions: &image_positions,
        allow_single_column,
        layout_hints,
        #[cfg(feature = "layout-detection")]
        layout,
    })?;
    #[cfg(ocr_native)]
    let outlined_ocr_pages = if cut_short {
        if super::outline_ocr::requested(config) {
            skipped_stages.push("outline OCR candidates");
        }
        OutlinedPages::default()
    } else {
        let mut pages = super::outline_ocr::candidates(
            &doc.doc,
            config,
            &native_text,
            boundaries.as_deref().unwrap_or(&[]),
            &tables,
        );
        if !tables.is_empty() {
            super::outline_ocr::mark_covered_table_pages(&mut pages, &doc.doc, config, &tables);
        }
        pages
    };
    #[cfg(not(ocr_native))]
    let outlined_ocr_pages = OutlinedPages::default();

    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    if outlined_ocr_pages.unchecked > 0 {
        extraction_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("pdf_time_limit"),
            message: std::borrow::Cow::Owned(format!(
                "The check for text in pictures reached its share of extraction_timeout_secs, so {} pages were \
                 not checked for text in pictures.",
                outlined_ocr_pages.unchecked
            )),
        });
    }

    let NativePageMetadata {
        form_fields,
        hidden_form_fields,
        page_labels,
    } = attach_native_page_metadata(NativePageMetadataInput {
        doc,
        config,
        truncated,
        cut_short,
        geometry_enabled,
        page_contents: &mut page_contents,
        extraction_warnings: &mut extraction_warnings,
        skipped_stages: &mut skipped_stages,
        #[cfg(feature = "plan-regions")]
        plan_region_settings,
        #[cfg(feature = "plan-regions")]
        extract_vector_geometry,
    });
    extraction_warnings.extend(dropped_white_text_warning(&doc.doc.dropped_white_text_spans()));
    extraction_warnings.extend(unreadable_pages_warning(&doc.doc.unreadable_content_pages()));
    if doc.doc.looks_cut_off() {
        crate::core::diagnostics::push_warning(
            &mut extraction_warnings,
            "pdf_truncated",
            "The PDF ends early and looks incomplete; pages may be missing",
        );
    }

    if !skipped_stages.is_empty() {
        extraction_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("pdf_time_limit"),
            message: std::borrow::Cow::Owned(format!(
                "Skipped after extraction_timeout_secs was reached: {}.",
                skipped_stages.join(", ")
            )),
        });
    }

    Ok(NativeExtraction {
        metadata: pdf_metadata,
        text: native_text,
        tables,
        page_contents,
        boundaries,
        document: pre_rendered_doc,
        footer_folios,
        annotation_text_fallback,
        annotations,
        images,
        form_fields,
        warnings: extraction_warnings,
        page_labels,
        coordinate_frames: pdf_page_coordinate_frames,
        outlined_ocr_pages,
        hidden_form_fields,
    })
}

struct NativeTextPlan<'a> {
    original_config: &'a ExtractionConfig,
    tracked_config: Option<ExtractionConfig>,
    page_structure_was_implicitly_tracked: bool,
    hierarchy_enabled: bool,
    text_layer_image_policy_enabled: bool,
    geometry_enabled: bool,
    #[cfg(feature = "plan-regions")]
    plan_region_settings: Option<&'a crate::core::config::PlanRegionConfig>,
    #[cfg(feature = "plan-regions")]
    extract_vector_geometry: bool,
}

fn native_text_plan(config: &ExtractionConfig) -> NativeTextPlan<'_> {
    let annotation_fallback_requested = !config
        .pdf_options
        .as_ref()
        .is_some_and(|options| options.extract_annotations);
    // The outline OCR search reads each page's text by its boundaries, so it needs them tracked too. ~keep
    #[cfg(ocr_native)]
    let outline_search_requested = super::outline_ocr::requested(config);
    #[cfg(not(ocr_native))]
    let outline_search_requested = false;
    let text_layer_image_policy_enabled = config
        .images
        .as_ref()
        .is_some_and(|images| images.text_layer_image_policy != crate::core::config::TextLayerImagePolicy::Extract);
    let force_boundary_page_tracking =
        (annotation_fallback_requested || outline_search_requested || text_layer_image_policy_enabled)
            && config.pages.is_none();
    let hierarchy_enabled = config
        .pdf_options
        .as_ref()
        .is_some_and(|options| options.hierarchy.as_ref().is_some_and(|hierarchy| hierarchy.enabled));
    // ~keep A `PageHierarchy` can only be hung off a `PageContent` (`pages.rs`'s
    // `assign_hierarchy_to_pages`), and `page_contents` is produced only when
    // `pages.extract_pages` is set. `PageConfig::default()` leaves that `false`, so
    // `pdf_options.hierarchy.enabled` was a silent no-op unless the caller also set an
    // unrelated flag nothing in the hierarchy config points at: headings were detected, then
    // dropped for want of a page to attach them to (CI E2E `test_pdf_hierarchy_config`).
    // Asking for the hierarchy is the opt-in for the per-page tracking it requires.
    let force_hierarchy_page_tracking =
        hierarchy_enabled && !config.pages.as_ref().is_some_and(|pages| pages.extract_pages);
    // Vector geometry is returned on `PageContent`, so the same rule applies: asking for it
    // is the opt-in for the per-page tracking it needs. Closed regions are computed from
    // those same paths, so asking for them also turns the geometry pass on internally.
    let extract_vector_geometry = config
        .pdf_options
        .as_ref()
        .is_some_and(|options| options.extract_vector_geometry);
    #[cfg(feature = "plan-regions")]
    let plan_region_settings = config
        .pdf_options
        .as_ref()
        .and_then(|options| options.plan_regions.as_ref())
        .filter(|regions| regions.enabled);
    #[cfg(not(feature = "plan-regions"))]
    let plan_region_settings: Option<&crate::core::config::PlanRegionConfig> = None;
    let geometry_enabled = extract_vector_geometry || plan_region_settings.is_some();
    let force_geometry_page_tracking =
        geometry_enabled && !config.pages.as_ref().is_some_and(|pages| pages.extract_pages);
    let tracked_config =
        if force_boundary_page_tracking || force_hierarchy_page_tracking || force_geometry_page_tracking {
            let mut tracked_config = config.clone();
            let mut page_config = tracked_config.pages.take().unwrap_or_default();
            if force_hierarchy_page_tracking || force_geometry_page_tracking {
                page_config.extract_pages = true;
            }
            tracked_config.pages = Some(page_config);
            Some(tracked_config)
        } else {
            None
        };
    let page_structure_was_implicitly_tracked =
        force_boundary_page_tracking && !crate::pdf::native::text::page_boundaries_required(config);

    NativeTextPlan {
        original_config: config,
        tracked_config,
        page_structure_was_implicitly_tracked,
        hierarchy_enabled,
        text_layer_image_policy_enabled,
        geometry_enabled,
        #[cfg(feature = "plan-regions")]
        plan_region_settings,
        #[cfg(feature = "plan-regions")]
        extract_vector_geometry,
    }
}

struct NativeImageInput<'a> {
    doc: &'a mut crate::pdf::native::NativeDocument,
    config: &'a ExtractionConfig,
    truncated: bool,
    cut_short: bool,
    images_extraction_enabled: bool,
    ocr_inline_images: bool,
    text_layer_image_policy_enabled: bool,
    native_text: &'a str,
    page_contents: Option<&'a [PageContent]>,
    boundaries: Option<&'a [PageBoundary]>,
    pdf_metadata: &'a mut crate::pdf::metadata::PdfExtractionMetadata,
    extraction_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    skipped_stages: &'a mut Vec<&'static str>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
    gap: &'a mut crate::extraction::image_ocr::pdf_gap::Published,
}

type NativeImageExtraction = (Option<Vec<crate::types::ExtractedImage>>, Vec<(u32, u32)>);

fn extract_native_images(input: NativeImageInput<'_>) -> Result<NativeImageExtraction> {
    let NativeImageInput {
        doc,
        config,
        truncated,
        cut_short,
        images_extraction_enabled,
        ocr_inline_images,
        text_layer_image_policy_enabled,
        native_text,
        page_contents,
        boundaries,
        pdf_metadata,
        extraction_warnings,
        skipped_stages,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        gap,
    } = input;
    // Non-empty only when OCR is the SOLE reason `images_extraction_enabled` is true, so a
    // full-page image on an already-text-bearing page can skip its decode entirely instead of
    // being decoded, PNG re-encoded, and thrown away by `drop_ocr_only_images` (GH#1732). Any
    // other consumer of image bytes leaves this empty and every image decodes as before. ~keep
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let ocr_skip_candidate_pages = if only_reason_images_were_requested_is_ocr(config, ocr_inline_images) {
        crate::pdf::native::images::ocr_skip_candidate_pages(pdf_metadata.page_structure.as_ref())
    } else {
        std::collections::HashMap::new()
    };
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    let ocr_skip_candidate_pages: std::collections::HashMap<u32, (f64, f64)> = std::collections::HashMap::new();

    if cut_short && (images_extraction_enabled || ocr_inline_images) {
        skipped_stages.push("images");
    }
    #[cfg(feature = "ocr-pipeline")]
    let plausibility_scan = if !cut_short {
        Some(super::record_implausible_text_pages(
            config,
            pdf_metadata,
            native_text,
            boundaries,
            extraction_warnings,
        ))
    } else {
        None
    };
    let text_layer_image_actions =
        if !cut_short && (images_extraction_enabled || ocr_inline_images) && text_layer_image_policy_enabled {
            text_layer_image_actions_for(
                config,
                native_text,
                page_contents,
                boundaries,
                doc.doc.page_count().ok(),
                pdf_metadata,
                #[cfg(feature = "ocr-pipeline")]
                plausibility_scan.as_ref(),
            )
        } else {
            crate::pdf::native::images::TextLayerImageActions::new()
        };
    if !text_layer_image_actions.is_empty()
        && let Some(images) = config.images.as_ref()
    {
        extraction_warnings.push(text_layer_image_policy_warning(
            images.text_layer_image_policy,
            &text_layer_image_actions,
            images.effective_text_layer_max_image_dimension(),
        ));
    }
    let (images, image_positions) = if !cut_short && (images_extraction_enabled || ocr_inline_images) {
        let max_images = config.images.as_ref().and_then(|i| i.max_images_per_page);
        let (extracted, image_warnings) = crate::pdf::native::images::extract_images_with_data_and_text_layer_actions(
            doc,
            truncated,
            max_images,
            config.runtime.cancel_token.as_ref(),
            &ocr_skip_candidate_pages,
            &text_layer_image_actions,
            crate::pdf::native::images::image_byte_budget(config.security_limits.as_ref()),
        )
        .map_err(|e| crate::error::XbergError::Parsing {
            message: format!("xberg_native_pdf image extraction failed: {e}"),
            source: None,
        })?;
        extraction_warnings.extend(image_warnings);
        // The pictures of a PDF page state the size they are painted at: the OCR read takes its
        // resolution from that size, so it is read here while the page handles are at hand. ~keep
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if config.runs_ocr_on_embedded_images() {
            gap.dpis = crate::pdf::native::proven_dpi::placed_picture_dpis(
                &doc.doc,
                &extracted,
                &config.security_limits.clone().unwrap_or_default(),
            );
            gap.matrices = crate::extraction::image_ocr::layer_words::picture_matrices(&doc.doc, &extracted);
            gap.layer_words =
                crate::extraction::image_ocr::layer_words::words_under_pictures(&doc.doc, &extracted, &gap.matrices);
        }
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
        if crate::extraction::image_ocr::pdf_gap::eligible(config)
            && let [image] = extracted.as_slice()
        {
            let ocr_limits = config.ocr.as_ref().and_then(|ocr| ocr.security_limits.as_ref());
            let mut limits = config
                .security_limits
                .as_ref()
                .or(ocr_limits)
                .cloned()
                .unwrap_or_default();
            limits.max_content_size = ocr_limits.map_or(limits.max_content_size, |ocr| {
                limits.max_content_size.min(ocr.max_content_size)
            });
            gap.placement = super::ocr::embedded_gap_placement(&doc.doc, image, &limits);
        }

        let positions: Vec<(u32, u32)> = extracted
            .iter()
            .map(|img| (img.page_number.unwrap_or(1), img.image_index))
            .collect();
        (Some(extracted), positions)
    } else {
        (None, Vec::new())
    };

    Ok((images, image_positions))
}

struct NativeTablePass {
    tables: Vec<Table>,
    native_table_grids: Vec<NativeTableMetadata>,
    extracted_hierarchy_segments: Option<NativeHierarchySegments>,
    allow_single_column: bool,
    cut_short: bool,
    needs_structured: bool,
}

fn extract_native_table_pass(
    doc: &mut crate::pdf::native::NativeDocument,
    config: &ExtractionConfig,
    artifacts: crate::pdf::native::hierarchy::ArtifactRetention,
    cut_short: bool,
    needs_structured: bool,
    skipped_stages: &mut Vec<&'static str>,
    extraction_warnings: &mut Vec<crate::types::ProcessingWarning>,
) -> NativeTablePass {
    if cut_short && needs_structured {
        skipped_stages.push("document structure");
    }
    let needs_structured = needs_structured && !cut_short;
    let retain_hierarchy_segments = needs_structured && !config.ocr_mode.forces_all();

    // The text passes are done; table ruling decodes the Forms it walks on its own. ~keep
    doc.doc.release_form_stream_cache();
    xberg_native_pdf::release_memory::return_freed_memory_to_os();

    let tables_requested = config.pdf_options.as_ref().is_none_or(|opts| opts.extract_tables);
    if cut_short && tables_requested {
        skipped_stages.push("tables");
    }
    let extract_tables_flag = !cut_short && tables_requested;
    let allow_single_column = config
        .pdf_options
        .as_ref()
        .is_some_and(|o| o.allow_single_column_tables);
    let mut tables_cut = false;
    let (tables, native_table_grids, extracted_hierarchy_segments, table_warnings) = if extract_tables_flag {
        native_tables::extract_native_tables(
            doc,
            config,
            allow_single_column,
            artifacts,
            retain_hierarchy_segments,
            &mut tables_cut,
        )
    } else {
        (Vec::new(), Vec::new(), None, Vec::new())
    };
    extraction_warnings.extend(table_warnings);
    // The table and structure passes are done with their per-page buffers; give the OS the pages
    // before annotations, images and the output assembly allocate on top. ~keep
    xberg_native_pdf::release_memory::return_freed_memory_to_os();

    // A table or segment loop the time limit stopped leaves pages unread, so the stages after it give
    // way too. ~keep
    let cut_in_tables = !cut_short && cut_short_by_time_limit(config);
    if cut_in_tables {
        #[cfg(feature = "ocr-pipeline")]
        skipped_stages.push("scan grading");
        if tables_cut {
            skipped_stages.push("tables");
        }
        if needs_structured {
            skipped_stages.push("document structure");
        }
    }
    let cut_short = cut_short || cut_in_tables;
    let needs_structured = needs_structured && !cut_in_tables;

    NativeTablePass {
        tables,
        native_table_grids,
        extracted_hierarchy_segments,
        allow_single_column,
        cut_short,
        needs_structured,
    }
}

fn native_page_coordinate_frames(
    doc: &crate::pdf::native::NativeDocument,
) -> Vec<crate::types::PdfPageCoordinateFrame> {
    // GH#1653 + GH#1654: one raw-MediaBox coordinate frame per page with a usable MediaBox
    // and a `/Rotate` that is absent or well-formed. Computed here while the native document is
    // still in scope; page geometry (including tables and hierarchy boxes) uses this frame.
    (0..doc.doc.page_count().unwrap_or(0))
        .filter_map(|page_index| {
            let (llx, lly, urx, ury) = doc.doc.get_page_media_box(page_index).ok()?;
            // Fail closed by omission (GH#1654): a page whose `/Rotate` is present but
            // malformed gets no record at all rather than a silently-degraded
            // `clockwise_rotation: 0`, which would be indistinguishable from an honestly
            // absent `/Rotate`. ~keep
            let rotation = match doc.doc.get_page_rotation_status(page_index) {
                Ok(xberg_native_pdf::PageRotation::Absent) => 0,
                Ok(xberg_native_pdf::PageRotation::Valid(rotation)) => rotation,
                Ok(xberg_native_pdf::PageRotation::Malformed) | Err(_) => return None,
            };
            crate::types::PdfPageCoordinateFrame::from_media_box((page_index + 1) as u32, llx, lly, urx, ury, rotation)
        })
        .collect()
}

struct NativeStructureInput<'a> {
    doc: &'a mut crate::pdf::native::NativeDocument,
    config: &'a ExtractionConfig,
    outline_entries: &'a [crate::pdf::bookmarks::PdfOutlineEntry],
    artifacts: crate::pdf::native::hierarchy::ArtifactRetention,
    margins: crate::pdf::native::text::PageMarginFractions,
    needs_structured: bool,
    cut_short: bool,
    skipped_stages: &'a mut Vec<&'static str>,
    extraction_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    tables: &'a mut Vec<Table>,
    native_table_grids: &'a [NativeTableMetadata],
    extracted_hierarchy_segments: &'a mut Option<NativeHierarchySegments>,
    ruled_count: usize,
    complete_table_mask: &'a [bool],
    closed_box_mask: &'a [bool],
    verified_schemas: &'a [crate::pdf::native::table::repeated_schema_header::VerifiedSchema],
    financial_rows: &'a crate::pdf::native::text::NativeFinancialRows,
    images_extraction_enabled: bool,
    images: Option<&'a [crate::types::ExtractedImage]>,
    image_positions: &'a [(u32, u32)],
    allow_single_column: bool,
    layout_hints: Option<&'a [Vec<crate::pdf::structure::types::LayoutHint>]>,
    #[cfg(feature = "layout-detection")]
    layout: NativeLayoutInput<'a>,
}

struct NativeStructureOutput {
    document: Option<crate::types::internal::InternalDocument>,
    footer_folios: Vec<crate::pdf::structure::pipeline::NativeFooterFolio>,
    cut_short: bool,
}

fn build_native_structure(input: NativeStructureInput<'_>) -> Result<NativeStructureOutput> {
    let NativeStructureInput {
        doc,
        config,
        outline_entries,
        artifacts,
        margins,
        needs_structured,
        cut_short,
        skipped_stages,
        extraction_warnings,
        tables,
        native_table_grids,
        extracted_hierarchy_segments,
        ruled_count,
        complete_table_mask,
        closed_box_mask,
        verified_schemas,
        financial_rows,
        images_extraction_enabled,
        images,
        image_positions,
        allow_single_column,
        layout_hints,
        #[cfg(feature = "layout-detection")]
        layout,
    } = input;
    use crate::pdf::native::table::repeated_schema_header;
    let mut structure_segments = if needs_structured && !config.ocr_mode.forces_all() {
        Some(match extracted_hierarchy_segments.take() {
            Some(segments) => (segments.pages, segments.used_structure_tree),
            None => crate::pdf::native::hierarchy::script_evidence::extract_all_segment_carriers(
                doc,
                artifacts,
                config.runtime.cancel_token.as_ref(),
            )
            .map_err(|error| match error {
                crate::pdf::error::PdfError::Cancelled => crate::XbergError::Cancelled,
                error => crate::XbergError::Parsing {
                    message: format!("xberg_native_pdf hierarchy extraction failed: {error}"),
                    source: None,
                },
            })?,
        })
    } else {
        None
    };
    // Unread pages have no segments, and a structure built without them would drop their text. ~keep
    let cut_in_segments = !cut_short && cut_short_by_time_limit(config);
    if cut_in_segments {
        skipped_stages.push("document structure");
        structure_segments = None;
    }
    let cut_short = cut_short || cut_in_segments;
    let mut footer_folios = Vec::new();
    let mut pre_rendered_doc = if let Some((mut native_pages, used_structure_tree)) = structure_segments {
        let k = hierarchy_cluster_count(config);

        // `HierarchyConfig::include_bbox` (default `true`): when explicitly disabled,
        // bounding-box info is stripped from every structural element below so
        // `assign_hierarchy_to_pages` (extractors/pdf/pages.rs) — which maps
        // `element.bbox` straight onto each `HierarchicalBlock.bbox` — omits it too. ~keep
        let include_bbox = config
            .pdf_options
            .as_ref()
            .and_then(|opts| opts.hierarchy.as_ref())
            .map(|h| h.include_bbox)
            .unwrap_or(true);

        let (strip_repeating_text, include_headers, include_footers, include_footnotes, include_watermarks) = config
            .content_filter
            .as_ref()
            .map(|cf| {
                (
                    cf.strip_repeating_text,
                    cf.include_headers,
                    cf.include_footers,
                    cf.include_footnotes,
                    cf.include_watermarks,
                )
            })
            .unwrap_or((true, false, false, false, false));

        if config.pdf_options.as_ref().is_some_and(|options| options.reading_order) {
            for page in &mut native_pages {
                page.clear_prose_rows();
            }
        }

        let excluded_layers = xberg_native_pdf::optional_content::compute_default_off_layers(&doc.doc);
        for (page_index, page) in native_pages.iter_mut().enumerate() {
            let (_, lower_y, _, upper_y) =
                doc.doc
                    .get_page_media_box(page_index)
                    .map_err(|error| crate::error::XbergError::Parsing {
                        message: format!(
                            "xberg_native_pdf failed to read page {} media box for margin filtering: {error}",
                            page_index + 1
                        ),
                        source: None,
                    })?;
            let bounds = (lower_y.min(upper_y), lower_y.max(upper_y));
            // The read the page's segments came from, served by the page-pass cache. It holds no
            // widget text. ~keep
            let read = || {
                doc.doc
                    .extract_spans_with_reading_order(page_index, xberg_native_pdf::document::ReadingOrder::TopToBottom)
                    .unwrap_or_default()
            };
            page.captions = crate::pdf::native::captions::page_captions(
                &doc.doc,
                page_index,
                bounds,
                margins,
                &excluded_layers,
                read,
            );
            if !page.captions.is_empty() {
                // The same rule as the flat text. ~keep
                let content = crate::pdf::native::text::assemble_page_text(&read());
                let mut captioned = content.clone();
                for caption in &page.captions {
                    captioned.push('\n');
                    captioned.push_str(&caption.text);
                }
                if !crate::pdf::native::captions::page_takes_captions(&content, &captioned, Some(config)) {
                    page.captions.clear();
                }
            }
            page.retain_segments(|segment| {
                crate::pdf::native::text::baseline_is_inside_page_margins(
                    segment.baseline_y,
                    lower_y.min(upper_y),
                    lower_y.max(upper_y),
                    margins,
                )
            });
        }

        let total_segs: usize = native_pages.iter().map(|page| page.segments.len()).sum();
        tracing::debug!(
            total_segs,
            k,
            used_structure_tree,
            "native structure: extracted segments for heading detection"
        );

        let image_anchor = image_anchor(config);
        let inject_placeholders = images_extraction_enabled && image_anchor != ImageAnchor::None;

        match crate::pdf::structure::pipeline::extract_document_structure_from_native_pages(
            &doc.doc,
            native_pages,
            &native_table_grids
                .iter()
                .filter_map(|metadata| metadata.source_members.as_ref())
                .collect::<Vec<_>>(),
            crate::pdf::structure::pipeline::NativeTablePlan {
                ruled_count,
                complete: complete_table_mask,
                closed_box: closed_box_mask,
            },
            verified_schemas,
            crate::pdf::structure::SegmentStructureConfig {
                k_clusters: k,
                tables,
                outline_entries,
                strip_repeating_text,
                include_headers,
                include_footers,
                include_footnotes,
                include_watermarks,
                used_structure_tree,
                ocr_text: false,
                image_positions,
                images,
                inject_placeholders,
                layout_hints,
                allow_single_column,
                cancel_token: config.runtime.cancel_token.as_ref(),
                #[cfg(feature = "layout-detection")]
                layout_images: layout.images,
                #[cfg(feature = "layout-detection")]
                layout_results: layout.results,
                #[cfg(feature = "layout-detection")]
                table_model: config.layout.as_ref().map(|l| l.table_model).unwrap_or_default(),
                #[cfg(feature = "layout-detection")]
                table_overlap_preference: config
                    .layout
                    .as_ref()
                    .map(|l| l.table_overlap_preference)
                    .unwrap_or_default(),
                #[cfg(feature = "layout-detection")]
                acceleration: effective_layout_acceleration(config, layout.acceleration),
                #[cfg(feature = "layout-detection")]
                session_thread_budget: config.thread_budget(),
                #[cfg(feature = "layout-detection")]
                split_at_formula_regions: super::formula_model_configured(config),
            },
        ) {
            Ok((mut structured_doc, mut folios)) if !structured_doc.elements.is_empty() => {
                if config.content_filter.is_none()
                    && config.output_format == crate::core::config::OutputFormat::Markdown
                {
                    if !include_bbox {
                        // The caller disabled structural geometry on this document.
                        folios.clear();
                    }
                    footer_folios = folios;
                }
                extraction_warnings.append(&mut structured_doc.processing_warnings);
                #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
                if image_anchor == ImageAnchor::OcrTextOnly {
                    anchor_images_as_ocr_text(&mut structured_doc);
                }
                tracing::debug!(
                    elements = structured_doc.elements.len(),
                    has_headings = structured_doc
                        .elements
                        .iter()
                        .any(|e| matches!(e.kind, crate::types::internal::ElementKind::Heading { .. })),
                    "native structure: render succeeded"
                );
                if !include_bbox {
                    for element in &mut structured_doc.elements {
                        element.bbox = None;
                    }
                }
                Some(structured_doc)
            }
            Ok((mut structured_doc, _)) => {
                extraction_warnings.append(&mut structured_doc.processing_warnings);
                tracing::warn!("native structure: rendering produced empty output, falling back to plain text");
                None
            }
            Err(e) => {
                tracing::warn!(
                    "native structure: rendering failed: {:?}, falling back to plain text",
                    e
                );
                None
            }
        }
    } else {
        None
    };

    // Column labels describe the retained table, never guide repairs or stitching. ~keep
    for (table, metadata) in tables.iter_mut().zip(native_table_grids) {
        metadata.retain_column_labels(table);
    }
    repeated_schema_header::retain_labels(
        verified_schemas,
        tables,
        pre_rendered_doc
            .as_mut()
            .map_or(&mut [], |document| &mut document.tables),
    );
    if let Some(document) = &mut pre_rendered_doc {
        attach_native_table_grids(document, tables, native_table_grids)?;
    }
    retain_headerless_financial_tables(tables, native_table_grids, financial_rows, pre_rendered_doc.as_mut());

    repeated_schema_header::apply_splits(verified_schemas, tables, false);

    Ok(NativeStructureOutput {
        document: pre_rendered_doc,
        footer_folios,
        cut_short,
    })
}

struct NativePageMetadataInput<'a> {
    doc: &'a mut crate::pdf::native::NativeDocument,
    config: &'a ExtractionConfig,
    truncated: bool,
    cut_short: bool,
    geometry_enabled: bool,
    page_contents: &'a mut Option<Vec<PageContent>>,
    extraction_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    skipped_stages: &'a mut Vec<&'static str>,
    #[cfg(feature = "plan-regions")]
    plan_region_settings: Option<&'a crate::core::config::PlanRegionConfig>,
    #[cfg(feature = "plan-regions")]
    extract_vector_geometry: bool,
}

struct NativePageMetadata {
    form_fields: Vec<crate::types::PdfFormField>,
    hidden_form_fields: std::collections::HashSet<usize>,
    page_labels: Option<Vec<String>>,
}

fn attach_native_page_metadata(input: NativePageMetadataInput<'_>) -> NativePageMetadata {
    let NativePageMetadataInput {
        doc,
        config,
        truncated,
        cut_short,
        geometry_enabled,
        page_contents,
        extraction_warnings,
        skipped_stages,
        #[cfg(feature = "plan-regions")]
        plan_region_settings,
        #[cfg(feature = "plan-regions")]
        extract_vector_geometry,
    } = input;
    let form_fields_requested = config.pdf_options.as_ref().is_none_or(|opts| opts.extract_form_fields);
    if cut_short && form_fields_requested {
        skipped_stages.push("form fields");
    }
    let (form_fields, hidden_form_fields) = if !cut_short && form_fields_requested {
        let (fields, hidden_indices, form_warnings) = crate::pdf::native::forms::extract_form_fields(doc, truncated);
        extraction_warnings.extend(form_warnings);
        (fields, hidden_indices)
    } else {
        (Vec::new(), std::collections::HashSet::new())
    };

    // Issue #66: `/PageLabels` (roman-numeral front matter, per-section
    // numbering, ...). `None` when the document defines none, which is the
    // common case.
    let page_labels = crate::pdf::native::metadata::extract_page_labels_all(doc).unwrap_or_else(|e| {
        tracing::debug!("page label extraction failed: {e}");
        None
    });

    if !cut_short && let Some(pages) = page_contents.as_mut() {
        crate::extraction::plan_geometry::viewports::attach_page_viewports(&doc.doc, pages);
    }

    if cut_short && geometry_enabled {
        skipped_stages.push("vector geometry");
    }
    if geometry_enabled
        && !cut_short
        && let Some(pages) = page_contents.as_mut()
    {
        crate::pdf::native::geometry::attach_page_geometry(&doc.doc, pages);
        #[cfg(feature = "plan-regions")]
        if let Some(settings) = plan_region_settings {
            crate::extraction::plan_geometry::regions::attach_plan_regions(
                &doc.doc,
                pages,
                settings,
                extract_vector_geometry,
            );
        }
    }

    NativePageMetadata {
        form_fields,
        hidden_form_fields,
        page_labels,
    }
}

/// Apply reading-order reordering using layout-detected regions.
///
/// Extracts text spans from each page, projects them onto layout regions,
/// performs column detection, and rebuilds the text in natural reading order.
///
/// Returns the reordered text string together with page boundaries recomputed
/// against it — the rebuilt string has a different byte layout, so boundaries
/// from the original extraction must not be used to index it. An empty
/// boundary vector means the text was returned unchanged. Page markers from
/// `page_config` are preserved in the rebuilt text.
///
/// Also returns the reordered text for each page individually (no markers or
/// separators), so callers can patch per-page assemblies — such as
/// `PageContent::content` — that are built independently of the joined
/// document text and would otherwise keep the original, unreordered text.
#[cfg(feature = "layout-detection")]
fn apply_reading_order_reordering(
    doc: &mut crate::pdf::native::NativeDocument,
    native_text: &str,
    layout_hints_per_page: &[Vec<crate::pdf::structure::types::LayoutHint>],
    page_config: Option<&crate::core::config::PageConfig>,
    margins: crate::pdf::native::text::PageMarginFractions,
    region_text_layout: Option<&crate::core::layout_pages::RegionTextLayout>,
    config: Option<&ExtractionConfig>,
) -> Result<(String, Vec<crate::types::PageBoundary>, Vec<String>)> {
    use crate::extractors::pdf::{reading_order, rotation::page_has_rotated_spans};
    use crate::pdf::native::text::{
        LayoutOrder, assemble_upright_layout_text, extract_layout_ordered_page_text, rotation_span,
    };
    use xberg_native_pdf::layout::TextSpan as NativeSpan;

    let page_count = doc.doc.page_count().map_err(|e| crate::error::XbergError::Parsing {
        message: format!("reading-order reordering: failed to get page count: {e}"),
        source: None,
    })?;

    if layout_hints_per_page.len() != page_count {
        return Err(crate::error::XbergError::Parsing {
            message: format!(
                "reading-order reordering: layout hints count ({}) != page count ({})",
                layout_hints_per_page.len(),
                page_count
            ),
            source: None,
        });
    }

    let excluded_layers = xberg_native_pdf::optional_content::compute_default_off_layers(&doc.doc);
    let mut reordered_pages = Vec::with_capacity(page_count);
    let region_evidence = std::cell::RefCell::new(Vec::new());
    let native = &doc.doc;

    for (page_idx, hints) in layout_hints_per_page.iter().enumerate().take(page_count) {
        let assemble = |native_spans: &[NativeSpan], columns_reordered: bool| {
            let spans: Vec<_> = native_spans.iter().map(rotation_span).collect();
            let span_order: Vec<usize> = if columns_reordered && hints.len() == 1 {
                (0..spans.len()).collect()
            } else {
                reading_order::reorder_spans_by_layout(&spans, hints)
            };

            let text = if page_has_rotated_spans(&spans) {
                reading_order::assemble_reading_order_text(&spans, &span_order)
            } else if let Some(layout) = region_text_layout.filter(|layout| layout.selection.contains_index(page_idx))
                && let Some(classes) = layout
                    .detector_classes
                    .get(page_idx)
                    .filter(|classes| classes.len() == hints.len())
            {
                let (text, pending) =
                    layout_region_text::assemble(native, page_idx, native_spans, &spans, &span_order, hints, classes);
                region_evidence
                    .borrow_mut()
                    .extend(pending.map(|pending| (text.len(), pending)));
                text
            } else {
                assemble_upright_layout_text(native, page_idx, native_spans, &span_order)
            };
            let read: Vec<_> = span_order.iter().map(|&index| native_spans[index].clone()).collect();
            (text, read)
        };
        // A page without detections keeps the order of the ordinary read.
        let layout_order: Option<&LayoutOrder<'_>> = (!hints.is_empty()).then_some(&assemble as &LayoutOrder<'_>);
        let text = extract_layout_ordered_page_text(native, page_idx, &excluded_layers, config, margins, layout_order)
            .map_err(|e| crate::error::XbergError::Parsing {
                message: format!("reading-order reordering: failed to read page {}: {e}", page_idx + 1),
                source: None,
            })?;
        reordered_pages.push(text);
    }

    if reordered_pages.is_empty() {
        return Ok((native_text.to_string(), Vec::new(), Vec::new()));
    }

    if let Some(collector) = region_text_layout.and_then(|layout| layout.selection.region_text.as_ref()) {
        // Form values are appended after the ordered text, which leaves the region ranges valid. ~keep
        collector
            .lock()
            .extend(region_evidence.into_inner().into_iter().map(|(length, mut pending)| {
                let page = usize::try_from(pending.page_number)
                    .ok()
                    .and_then(|number| reordered_pages.get(number.checked_sub(1)?));
                if let Some(page) = page
                    && page
                        .get(..length)
                        .is_some_and(|ordered| blake3::hash(ordered.as_bytes()) == pending.fingerprint)
                {
                    pending.fingerprint = blake3::hash(page.as_bytes());
                }
                pending
            }));
    }
    let (content, boundaries) = join_pages_with_boundaries(&reordered_pages, page_config);
    Ok((content, boundaries, reordered_pages))
}

/// Patch each page's `PageContent::content` (and `is_blank`) with its
/// reordered text.
///
/// `PageContent` is built independently of the joined `native_text`/
/// `boundaries` returned by `extract_text_and_metadata`'s own per-page split
/// (see `extract_text_from_native_document` in `pdf/native/text.rs`), so
/// reordering only the joined document text — as `apply_reading_order_reordering`
/// used to do before this patch existed — left every page's own `content`
/// field stuck with the original, unreordered per-page text. GH#1358: this is
/// why AUTO and ALWAYS reading-order modes returned byte-identical
/// `pages[].content` even though the top-level text was already being
/// reordered — the two were never wired together.
///
/// Pairs by position: both vectors are built by iterating `0..page_count` in
/// the same order, so a short read on either side (mismatched page counts)
/// simply leaves the excess pages on either side untouched rather than
/// panicking.
#[cfg(feature = "layout-detection")]
fn apply_reordered_text_to_page_contents(
    page_contents: &mut Option<Vec<PageContent>>,
    reordered_per_page: Vec<String>,
) {
    let Some(pages) = page_contents else {
        return;
    };
    for (page, reordered_text) in pages.iter_mut().zip(reordered_per_page) {
        page.is_blank = Some(crate::extraction::blank_detection::is_page_text_blank(&reordered_text));
        page.content = reordered_text;
    }
}

/// Join per-page texts, recording each page's byte range in the combined
/// string, faithful to how `extract_text_from_native_document` assembles it:
/// a rendered page marker before each page when `insert_page_markers` is on,
/// otherwise `PAGE_SEPARATOR` between pages. Markers and separators belong
/// to no page.
fn join_pages_with_boundaries(
    pages: &[String],
    page_config: Option<&crate::core::config::PageConfig>,
) -> (String, Vec<crate::types::PageBoundary>) {
    let markers = page_config.filter(|c| c.insert_page_markers);
    let mut content = String::new();
    let mut boundaries = Vec::with_capacity(pages.len());
    for (idx, page_text) in pages.iter().enumerate() {
        if let Some(config) = markers {
            let marker = config.marker_format.replace("{page_num}", &(idx + 1).to_string());
            content.push_str(&marker);
        } else if idx > 0 {
            content.push_str(crate::pdf::native::text::PAGE_SEPARATOR);
        }
        let byte_start = content.len();
        content.push_str(page_text);
        boundaries.push(crate::types::PageBoundary {
            byte_start,
            byte_end: content.len(),
            page_number: idx as u32 + 1,
        });
    }
    (content, boundaries)
}

#[cfg(test)]
mod tests {
    use super::{
        dropped_white_text_warning, exposes_document_elements, hierarchy_cluster_count, map_native_text_error,
        needs_structured_extraction, page_has_exact_text_block, retain_segments_inside_page_margins,
        table_stage_failure_warning,
    };
    use crate::core::config::{ExtractionConfig, OutputFormat};

    /// One page with a visible line, a line in a layer that is off by default and a filled text field.
    #[cfg(feature = "layout-detection")]
    fn layered_form_page() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut pdf = Document::with_version("1.7");
        let pages = pdf.new_object_id();
        let layer = pdf.add_object(dictionary! { "Type" => "OCG", "Name" => Object::string_literal("Draft") });
        let font = pdf.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" });
        let content = b"BT /F1 12 Tf 40 700 Td (Visible body words) Tj ET\n\
            /OC /OC1 BDC BT /F1 12 Tf 40 650 Td (Unshown draft words) Tj ET EMC";
        let stream = pdf.add_object(Stream::new(dictionary! {}, content.to_vec()));
        let field = pdf.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Tx",
            "T" => Object::string_literal("name"), "V" => Object::string_literal("Jane Doe"),
            "Rect" => vec![40.into(), 600.into(), 200.into(), 620.into()],
        });
        let page = pdf.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => stream,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Annots" => vec![field.into()],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font },
                "Properties" => dictionary! { "OC1" => layer } },
        });
        pdf.objects.insert(
            pages,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
        );
        let root = pdf.add_object(dictionary! {
            "Type" => "Catalog", "Pages" => pages,
            "AcroForm" => dictionary! { "Fields" => vec![field.into()] },
            "OCProperties" => dictionary! { "OCGs" => vec![layer.into()],
                "D" => dictionary! { "OFF" => vec![layer.into()] } },
        });
        pdf.trailer.set("Root", root);
        let mut bytes = Vec::new();
        pdf.save_to(&mut bytes).expect("save the fixture");
        bytes
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn layout_ordered_pages_are_read_as_ordinary_pages_are() {
        use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};

        let mut doc = crate::pdf::native::NativeDocument::open_bytes(&layered_form_page()).expect("open");
        let whole_page = LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.9,
            left: 0.0,
            bottom: 0.0,
            right: 612.0,
            top: 792.0,
        };

        for hints in [vec![whole_page], Vec::new()] {
            let (text, _, pages) = super::apply_reading_order_reordering(
                &mut doc,
                "",
                &[hints],
                None,
                crate::pdf::native::text::PageMarginFractions::default(),
                None,
                None,
            )
            .expect("reorder");

            assert_eq!(pages, [text.as_str()]);
            assert!(text.contains("Visible body words"), "{text:?}");
            assert!(text.contains("Jane Doe"), "{text:?}");
            assert!(!text.contains("Unshown draft words"), "{text:?}");
        }
    }

    #[cfg(feature = "ocr-pipeline")]
    #[test]
    fn annotation_fallback_pages_hold_no_lost_glyph_markers() {
        let fallback = super::AnnotationTextFallback {
            native_pages: vec!["caf\u{FFFD}e".to_string(), String::new()],
            annotation_pages: vec![Vec::new(), vec!["a note".to_string()]],
        };
        let mut text = String::new();
        let mut page_contents = Some(super::super::native_finalize::page_contents_from_texts(&[
            "caf e".to_string(),
            String::new(),
        ]));
        let mut boundaries = None;
        let mut pdf_metadata = crate::pdf::metadata::PdfExtractionMetadata {
            title: None,
            subject: None,
            authors: None,
            keywords: None,
            created_at: None,
            modified_at: None,
            created_by: None,
            pdf_specific: Default::default(),
            page_structure: None,
        };

        super::apply_annotation_text_fallback(
            &fallback,
            None,
            None,
            false,
            super::AnnotationFallbackTarget {
                text: &mut text,
                page_contents: &mut page_contents,
                boundaries: &mut boundaries,
                pdf_metadata: &mut pdf_metadata,
                page_config: None,
            },
        );

        let pages: Vec<String> = page_contents.into_iter().flatten().map(|page| page.content).collect();
        assert_eq!(pages, ["caf e", "a note"]);
        assert!(
            text.contains('\u{FFFD}'),
            "the joined text is stripped and counted later: {text:?}"
        );
    }

    #[test]
    fn a_proven_headerless_financial_table_reports_no_header_in_tables_and_document() {
        use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
        let cells = vec![
            vec!["Rent".to_owned(), "1,200".to_owned()],
            vec!["Fees".to_owned(), "300".to_owned()],
        ];
        let table = || crate::types::Table {
            cells: cells.clone(),
            page_number: 1,
            ..Default::default()
        };
        let mut tables = vec![table()];
        let mut document = InternalDocument::new("pdf");
        document.tables.push(table());
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let financial_rows = std::collections::HashMap::from([(1_u32, cells.clone())]);

        super::retain_headerless_financial_tables(
            &mut tables,
            &[super::NativeTableMetadata::default()],
            &financial_rows,
            Some(&mut document),
        );

        for table in [&tables[0], &document.tables[0]] {
            assert!(!table.has_header, "{table:?}");
        }
        let markdown = crate::rendering::render_markdown(&document);
        assert!(markdown.starts_with("|  |  |\n"), "{markdown}");
    }

    #[test]
    fn dropped_white_text_warning_names_each_page_and_its_spans() {
        assert!(dropped_white_text_warning(&[]).is_none());

        let warning = dropped_white_text_warning(&[(0, 2), (4, 1)]).expect("spans were dropped");

        assert_eq!(warning.source, "pdf_white_text");
        assert_eq!(
            warning.message,
            "Dropped 3 white text span(s) that sit on no painted content, by page (spans): 1 (2), 5 (1). \
             Set pdf_options.keep_white_text to keep them."
        );
    }

    #[test]
    fn native_page_texts_borrows_page_text_instead_of_copying_it() {
        let page = |page_number: u32, content: &str| crate::types::PageContent {
            page_number,
            content: content.to_owned(),
            tables: Vec::new(),
            image_indices: Vec::new(),
            hierarchy: None,
            is_blank: None,
            layout_regions: Vec::new(),
            speaker_notes: None,
            section_name: None,
            sheet_name: None,
            ocr_confidence: None,
            native_content: None,
            geometry: None,
            viewports: Vec::new(),
            image_preprocessing: None,
        };
        let pages = vec![page(1, "first"), page(2, "  ")];

        let texts = super::native_page_texts("first\n\n  ", Some(&pages), None, 2);

        assert_eq!(texts, ["first", "  "]);
        assert_eq!(texts[0].as_ptr(), pages[0].content.as_ptr());
        assert_eq!(texts[1].as_ptr(), pages[1].content.as_ptr());
    }

    #[test]
    fn native_page_texts_slices_boundaries_and_falls_back_to_the_whole_text() {
        let text = "one\n\ntwo";
        let boundaries = [
            crate::types::PageBoundary {
                byte_start: 0,
                byte_end: 3,
                page_number: 1,
            },
            crate::types::PageBoundary {
                byte_start: 5,
                byte_end: 8,
                page_number: 2,
            },
        ];

        assert_eq!(
            super::native_page_texts(text, None, Some(&boundaries), 2),
            ["one", "two"]
        );
        assert_eq!(super::native_page_texts(text, None, None, 2), [text]);
        assert_eq!(super::native_page_texts(" \n", None, None, 3), ["", "", ""]);
    }

    #[test]
    fn usable_native_text_requires_non_blank_content_beyond_lost_glyphs() {
        assert!(!super::page_has_usable_native_text(""));
        assert!(!super::page_has_usable_native_text("  \n "));
        assert!(!super::page_has_usable_native_text("1"));
        assert!(!super::page_has_usable_native_text("\u{FFFD}\u{FFFD}\u{FFFD}"));
        assert!(super::page_has_usable_native_text("native text"));
    }

    #[cfg(pdf_ocr)]
    mod text_layer_policy_quality {
        use super::super::text_layer_image_actions_for;
        use crate::core::config::{ExtractionConfig, ImageExtractionConfig, OcrMode, TextLayerImagePolicy};
        use crate::pdf::metadata::{PdfExtractionMetadata, PdfMetadata};
        use crate::types::PageBoundary;

        const PROSE: &str = "When in the course of human events it becomes necessary for one people \
            to dissolve the political bands which have connected them with another and to assume among \
            the powers of the earth the separate and equal station to which the laws of nature and of \
            natures god entitle them a decent respect to the opinions of mankind requires that they \
            should declare the causes which impel them to the separation we hold these truths to be \
            self evident that all men are created equal that they are endowed by their creator with \
            certain unalienable rights that among these are life liberty and the pursuit of happiness";

        fn rot(text: &str, shift: u8) -> String {
            text.chars()
                .map(|c| {
                    if c.is_ascii_lowercase() {
                        ((((c as u8 - b'a') + shift) % 26) + b'a') as char
                    } else if c.is_ascii_uppercase() {
                        ((((c as u8 - b'A') + shift) % 26) + b'A') as char
                    } else {
                        c
                    }
                })
                .collect()
        }

        fn boundaries(pages: &[&str]) -> (String, Vec<PageBoundary>) {
            let mut text = String::new();
            let mut bounds = Vec::new();
            for (index, page) in pages.iter().enumerate() {
                let start = text.len();
                text.push_str(page);
                bounds.push(PageBoundary {
                    page_number: index as u32 + 1,
                    byte_start: start,
                    byte_end: text.len(),
                });
            }
            (text, bounds)
        }

        fn metadata_with_signals(
            page_count: u32,
            scanned: Vec<u32>,
            fabricated: Vec<u32>,
            implausible: Vec<u32>,
        ) -> PdfExtractionMetadata {
            PdfExtractionMetadata {
                title: None,
                subject: None,
                authors: None,
                keywords: None,
                created_at: None,
                modified_at: None,
                created_by: None,
                pdf_specific: PdfMetadata {
                    page_count: Some(page_count),
                    scanned_confidence: Some(0.0),
                    scanned_pages: Some(scanned),
                    fabricated_text_pages: Some(fabricated),
                    implausible_text_pages: Some(implausible),
                    ..Default::default()
                },
                page_structure: None,
            }
        }

        fn skip_config(ocr_mode: OcrMode) -> ExtractionConfig {
            ExtractionConfig {
                ocr_mode,
                images: Some(ImageExtractionConfig {
                    extract_images: true,
                    text_layer_image_policy: TextLayerImagePolicy::Skip,
                    ..Default::default()
                }),
                ..Default::default()
            }
        }

        fn actions(
            config: &ExtractionConfig,
            text: &str,
            bounds: &[PageBoundary],
            metadata: &PdfExtractionMetadata,
        ) -> std::collections::HashMap<u32, crate::pdf::native::images::TextLayerImageAction> {
            let scan = crate::extractors::pdf::ocr::scan_text_plausibility(
                text,
                Some(bounds),
                metadata.pdf_specific.page_count,
                &crate::core::config::OcrQualityThresholds::default(),
            );
            text_layer_image_actions_for(
                config,
                text,
                None,
                Some(bounds),
                Some(bounds.len()),
                metadata,
                Some(&scan),
            )
        }

        #[test]
        fn plausible_page_is_actioned_and_default_extract_is_empty() {
            let (text, bounds) = boundaries(&[PROSE]);
            let metadata = metadata_with_signals(1, Vec::new(), Vec::new(), Vec::new());
            let config = skip_config(OcrMode::Auto);
            assert_eq!(actions(&config, &text, &bounds, &metadata).len(), 1);

            let default_config = ExtractionConfig {
                images: Some(ImageExtractionConfig::default()),
                ..Default::default()
            };
            assert!(actions(&default_config, &text, &bounds, &metadata).is_empty());
        }

        #[test]
        fn implausible_page_is_excluded() {
            let text = rot(PROSE, 3);
            let (text, bounds) = boundaries(&[text.as_str()]);
            let scan = crate::extractors::pdf::ocr::scan_text_plausibility(
                &text,
                Some(&bounds),
                Some(1),
                &crate::core::config::OcrQualityThresholds::default(),
            );
            assert_eq!(scan.implausible, vec![1], "fixture must be implausible");
            let metadata = metadata_with_signals(1, Vec::new(), Vec::new(), scan.implausible.clone());
            let config = skip_config(OcrMode::Auto);
            assert!(actions(&config, &text, &bounds, &metadata).is_empty());
        }

        #[test]
        fn garbled_and_ungraded_pages_are_excluded() {
            let garbled = "x y z a b c d e f g h i j k l m n o p q r s t u v w x y z a b ".repeat(20);
            let (text, bounds) = boundaries(&[garbled.as_str()]);
            let metadata = metadata_with_signals(1, Vec::new(), Vec::new(), Vec::new());
            let config = skip_config(OcrMode::Auto);
            assert!(
                actions(&config, &text, &bounds, &metadata).is_empty(),
                "garbled text must not qualify for the policy"
            );

            let (text, bounds) = boundaries(&["This page is too short to judge."]);
            assert!(
                actions(&config, &text, &bounds, &metadata).is_empty(),
                "ungraded/short pages must fail closed"
            );
        }

        #[test]
        fn forced_ocr_pages_and_modes_are_excluded() {
            let (text, bounds) = boundaries(&[PROSE, PROSE]);
            let metadata = metadata_with_signals(2, Vec::new(), Vec::new(), Vec::new());

            let page_forced = skip_config(OcrMode::ForcePages { pages: vec![1] });
            let selected = actions(&page_forced, &text, &bounds, &metadata);
            assert!(!selected.contains_key(&1), "forced OCR page must be preserved");
            assert!(selected.contains_key(&2), "non-forced plausible page is still actioned");

            let all_forced = skip_config(OcrMode::Force);
            assert!(actions(&all_forced, &text, &bounds, &metadata).is_empty());
        }

        #[test]
        fn scanned_fabricated_and_missing_grading_metadata_fail_closed() {
            let (text, bounds) = boundaries(&[PROSE]);
            let config = skip_config(OcrMode::Auto);

            for metadata in [
                metadata_with_signals(1, vec![1], Vec::new(), Vec::new()),
                metadata_with_signals(1, Vec::new(), vec![1], Vec::new()),
                metadata_with_signals(1, Vec::new(), Vec::new(), vec![1]),
            ] {
                assert!(actions(&config, &text, &bounds, &metadata).is_empty());
            }

            let mut missing_scan = metadata_with_signals(1, Vec::new(), Vec::new(), Vec::new());
            missing_scan.pdf_specific.scanned_confidence = None;
            assert!(actions(&config, &text, &bounds, &missing_scan).is_empty());

            let mut missing_pages = metadata_with_signals(1, Vec::new(), Vec::new(), Vec::new());
            missing_pages.pdf_specific.scanned_pages = None;
            assert!(actions(&config, &text, &bounds, &missing_pages).is_empty());

            let mut missing_fabricated = metadata_with_signals(1, Vec::new(), Vec::new(), Vec::new());
            missing_fabricated.pdf_specific.fabricated_text_pages = None;
            assert!(actions(&config, &text, &bounds, &missing_fabricated).is_empty());

            let mut missing_implausible = metadata_with_signals(1, Vec::new(), Vec::new(), Vec::new());
            missing_implausible.pdf_specific.implausible_text_pages = None;
            assert!(actions(&config, &text, &bounds, &missing_implausible).is_empty());
        }

        #[test]
        fn warning_summarizes_long_page_lists() {
            let mut actions = std::collections::HashMap::new();
            for page in 1..=12u32 {
                actions.insert(page, crate::pdf::native::images::TextLayerImageAction::Skip);
            }
            let warning = super::super::text_layer_image_policy_warning(TextLayerImagePolicy::Skip, &actions, 4096);
            let message = warning.message.as_ref();
            assert!(message.contains("1, 2, 3, 4, 5, 6, 7, 8, 9, 10"), "{message}");
            assert!(!message.contains("11,"), "list must be bounded: {message}");
            assert!(message.contains("and 2 more (12 total)"), "{message}");
        }
    }

    #[test]
    fn native_text_cancellation_remains_a_typed_cancellation() {
        let error = map_native_text_error(crate::pdf::error::PdfError::Cancelled);

        assert!(matches!(error, crate::XbergError::Cancelled));
    }

    // GH#1732: `only_reason_images_were_requested_is_ocr` must return `true` only when no
    // other consumer -- extract_images, captioning, QR codes, inline-image OCR, page rasters,
    // `pdf_options.extract_images`, or styled-HTML rendering -- would ever read image bytes.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    mod only_reason_is_ocr {
        use super::super::only_reason_images_were_requested_is_ocr;
        use crate::core::config::{
            ExtractionConfig, HtmlOutputConfig, ImageExtractionConfig, OcrConfig, OutputFormat, PdfConfig,
        };

        fn ocr_only_config() -> ExtractionConfig {
            ExtractionConfig {
                ocr: Some(OcrConfig::default()),
                ..Default::default()
            }
        }

        #[test]
        fn true_when_ocr_is_the_sole_consumer() {
            assert!(only_reason_images_were_requested_is_ocr(&ocr_only_config(), false));
        }

        #[test]
        fn false_when_ocr_is_not_configured() {
            assert!(!only_reason_images_were_requested_is_ocr(
                &ExtractionConfig::default(),
                false
            ));
        }

        #[test]
        fn false_when_extract_images_is_requested() {
            let config = ExtractionConfig {
                images: Some(ImageExtractionConfig {
                    extract_images: true,
                    ..Default::default()
                }),
                ..ocr_only_config()
            };
            assert!(!only_reason_images_were_requested_is_ocr(&config, false));
        }

        #[test]
        fn false_when_captioning_is_configured() {
            let config = ExtractionConfig {
                captioning: Some(crate::core::config::CaptioningConfig {
                    max_images: None,
                    llm: crate::core::config::LlmConfig::default(),
                    prompt: None,
                    min_image_area: 1,
                    alt_text: Default::default(),
                }),
                ..ocr_only_config()
            };
            assert!(!only_reason_images_were_requested_is_ocr(&config, false));
        }

        #[test]
        fn false_when_qr_codes_is_enabled() {
            let config = ExtractionConfig {
                qr_codes: Some(true),
                ..ocr_only_config()
            };
            assert!(!only_reason_images_were_requested_is_ocr(&config, false));
        }

        #[test]
        fn false_when_ocr_inline_images_is_requested() {
            assert!(!only_reason_images_were_requested_is_ocr(&ocr_only_config(), true));
        }

        #[test]
        fn false_when_page_rasters_are_included() {
            let config = ExtractionConfig {
                images: Some(ImageExtractionConfig {
                    extract_images: false,
                    include_page_rasters: true,
                    ..Default::default()
                }),
                ..ocr_only_config()
            };
            assert!(!only_reason_images_were_requested_is_ocr(&config, false));
        }

        #[test]
        fn false_when_pdf_options_extract_images_is_set() {
            let config = ExtractionConfig {
                pdf_options: Some(PdfConfig {
                    extract_images: true,
                    ..Default::default()
                }),
                ..ocr_only_config()
            };
            assert!(!only_reason_images_were_requested_is_ocr(&config, false));
        }

        #[test]
        fn true_when_styled_html_output_is_configured() {
            let config = ExtractionConfig {
                output_format: OutputFormat::Html,
                html_output: Some(HtmlOutputConfig::default()),
                ..ocr_only_config()
            };
            assert!(only_reason_images_were_requested_is_ocr(&config, false));
        }

        #[test]
        fn true_when_html_format_without_html_output_config() {
            let config = ExtractionConfig {
                output_format: OutputFormat::Html,
                ..ocr_only_config()
            };
            assert!(only_reason_images_were_requested_is_ocr(&config, false));
        }
    }

    #[test]
    fn should_match_multiline_annotation_as_contiguous_lines_inside_page_text() {
        assert!(page_has_exact_text_block(
            "HEADER\nLINE 1\nLINE 2\nFOOTER",
            "LINE 1\nLINE 2"
        ));
        assert!(!page_has_exact_text_block(
            "HEADER\nLINE 1\nUNRELATED\nLINE 2\nFOOTER",
            "LINE 1\nLINE 2"
        ));
    }

    #[test]
    fn should_use_public_hierarchy_default_for_implicit_structure() {
        let config = crate::core::config::ExtractionConfig::default();

        assert_eq!(
            hierarchy_cluster_count(&config),
            crate::core::config::HierarchyConfig::default().k_clusters
        );
    }

    #[test]
    fn should_filter_reused_hierarchy_segments_by_page_margins() {
        let segment = |text: &str, baseline_y: f32| crate::pdf::hierarchy::SegmentData {
            vertical_writing: false,
            text: text.to_string(),
            x: 20.0,
            y: baseline_y,
            width: 100.0,
            height: 10.0,
            font_size: 10.0,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            baseline_y,
            rotation_degrees: 0.0,
            assigned_role: None,
            ocr_heading_spans: None,
            heading_text: None,
            ink_extent: None,
            text_style: None,
            inferred_space_offsets: Vec::new(),
        };
        let mut segments = vec![
            segment("header", 1000.01),
            segment("top boundary", 1000.0),
            segment("body", 500.0),
            segment("bottom boundary", 150.0),
            segment("footer", 149.99),
        ];

        retain_segments_inside_page_margins(
            &mut segments,
            100.0,
            1100.0,
            crate::pdf::native::text::PageMarginFractions {
                top: 0.10,
                bottom: 0.05,
            },
        );

        assert_eq!(
            segments.iter().map(|segment| segment.text.as_str()).collect::<Vec<_>>(),
            ["top boundary", "body", "bottom boundary"]
        );
    }

    /// Characterises `table_stage_failure_warning`'s message format only — it constructs the
    /// error directly rather than driving a real xberg_native_pdf failure, so it does NOT prove any
    /// table-extraction pass can fail or panic. That coverage used to live in
    /// `crates/xberg/tests/issue_603_pdf_table_stage_failure_warning.rs` as
    /// `should_emit_pdf_tables_warning_when_whole_document_table_pass_panics`, driven through the
    /// public API against `test_documents/pdf/total_order_panic_1198_tables_path.pdf`. That
    /// fixture stopped panicking once the `xberg-native` fork picked up upstream commit
    /// `9b0f9c99` ("Fix reading-order sort panics on scanned/malformed PDFs (#807)"), which
    /// replaced the non-transitive pairwise tategaki column comparator with
    /// `sort_vertical_tategaki`, a genuine total order — `9b0f9c99` is an ancestor of the
    /// `xberg-native` 1.0.1 version this crate now consumes. No fixture in `test_documents/`
    /// still reaches a real `xberg_native_pdf` panic through the table-detection stage, so the old test
    /// asserted a panic-recovery warning against code that no longer panics. Do not re-add a
    /// test that asserts a panic on this fixture.
    #[test]
    fn table_stage_failure_warning_formats_the_message_it_promises() {
        let cause = "xberg_native_pdf panicked during table extraction: boom";
        let warning = table_stage_failure_warning("whole-document", &cause);

        assert_eq!(warning.source, "pdf_tables");
        let message = warning.message.as_ref();
        assert_eq!(
            message,
            "whole-document table extraction failed for the document: xberg_native_pdf panicked during table \
             extraction: boom; tables from this pass were skipped"
        );
    }

    /// Regression test for the defective `Custom(_)` catch-all shipped in #1388:
    /// `OutputFormat::FromStr` never rejects an unknown string, so a typo like
    /// `Custom("markdwon")` must not trigger the expensive native hierarchy pass —
    /// it can never be rendered, so running the full structure pass for it was pure
    /// waste. The engine rejects such a name before extraction; the plain fallback
    /// (`renderer_fallback_to_plain` in `core/pipeline/format.rs`) covers a renderer
    /// that is unregistered after that check, and a direct derivation call.
    #[test]
    fn should_not_trigger_structured_extraction_for_unregistered_custom_format() {
        let output_format = OutputFormat::Custom("markdwon".to_string());
        assert!(!needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &output_format,
            false,
            false
        ));
    }

    /// `DocTags` is a real, always-registered built-in renderer (see
    /// `plugins::registry::renderer::RendererRegistry`) and needs the same
    /// geometry/headings as Markdown, Djot, and HTML.
    #[test]
    fn should_trigger_structured_extraction_for_doctags_format() {
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::DocTags,
            false,
            false
        ));
    }

    /// DOCX is built from the Markdown rendering, so without the structured path
    /// a PDF converted to it has no headings or tables.
    #[cfg(feature = "office")]
    #[test]
    fn should_trigger_structured_extraction_for_docx_format() {
        let output_format = OutputFormat::Custom("docx".to_string());
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &output_format,
            false,
            false
        ));
    }

    /// PDF output is laid out from the Markdown rendering too.
    #[test]
    fn should_trigger_structured_extraction_for_pdf_format() {
        let output_format = OutputFormat::Custom("pdf".to_string());
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &output_format,
            false,
            false
        ));
    }

    /// A custom name that resolves to a built-in markup renderer gives the output of that built-in format.
    #[test]
    fn should_trigger_structured_extraction_for_custom_names_of_builtin_markup_renderers() {
        for name in ["markdown", "html", "djot", "doctags"] {
            let output_format = OutputFormat::Custom(name.to_string());
            assert!(
                needs_structured_extraction(
                    false,
                    false,
                    crate::plugins::set::default_plugin_set(),
                    &output_format,
                    false,
                    false
                ),
                "{name}"
            );
        }
        for name in ["plain", "dot", "Markdown"] {
            let output_format = OutputFormat::Custom(name.to_string());
            assert!(
                !needs_structured_extraction(
                    false,
                    false,
                    crate::plugins::set::default_plugin_set(),
                    &output_format,
                    false,
                    false
                ),
                "{name}"
            );
        }
    }

    /// The pre-existing markup formats must keep triggering the structured path.
    #[test]
    fn should_trigger_structured_extraction_for_markdown_djot_and_html() {
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Markdown,
            false,
            false
        ));
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Djot,
            false,
            false
        ));
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Html,
            false,
            false
        ));
    }

    /// Element-based results carry headings and lists whatever the output format (#961).
    #[test]
    fn should_expose_document_elements_for_element_based_results() {
        assert!(!exposes_document_elements(&ExtractionConfig::default()));
        let element_based = ExtractionConfig {
            result_format: crate::types::ResultFormat::ElementBased,
            ..Default::default()
        };
        assert!(exposes_document_elements(&element_based));
    }

    /// `Plain` and `Json` must not trigger the structured path on their own.
    #[test]
    fn should_not_trigger_structured_extraction_for_plain_or_json() {
        assert!(!needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Plain,
            false,
            false
        ));
        assert!(!needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Json,
            false,
            false
        ));
    }

    /// GH#1668: `include_document_structure` alone, with everything else left at
    /// its default (`Plain` output, no hierarchy, no inline OCR, no content
    /// filter), must trigger the structured path on its own. Before this fix a
    /// caller who set only this flag silently got `flat_pdf_document`'s
    /// paragraph-only elements, and the structure tree it asked for came back
    /// holding nothing else.
    #[test]
    fn should_trigger_structured_extraction_for_include_document_structure_alone() {
        assert!(needs_structured_extraction(
            false,
            true,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Plain,
            false,
            false
        ));
    }

    /// Hierarchy, inline-image OCR, and explicit content filtering require the
    /// structured path regardless of output format.
    #[test]
    fn should_trigger_structured_extraction_when_structure_dependent_options_are_enabled() {
        assert!(needs_structured_extraction(
            true,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Plain,
            false,
            false
        ));
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Plain,
            true,
            false
        ));
        assert!(needs_structured_extraction(
            false,
            false,
            crate::plugins::set::default_plugin_set(),
            &OutputFormat::Plain,
            false,
            true
        ));
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn cpu_layout_retry_override_controls_native_table_model() {
        use crate::core::config::{
            acceleration::{AccelerationConfig, ExecutionProviderType},
            layout::LayoutDetectionConfig,
        };

        let config = crate::ExtractionConfig {
            layout: Some(LayoutDetectionConfig {
                acceleration: Some(AccelerationConfig {
                    provider: ExecutionProviderType::CoreMl,
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let cpu = AccelerationConfig {
            provider: ExecutionProviderType::Cpu,
            ..Default::default()
        };

        assert_eq!(
            super::effective_layout_acceleration(&config, Some(&cpu)).map(|acceleration| &acceleration.provider),
            Some(&ExecutionProviderType::Cpu)
        );
        assert_eq!(
            super::effective_layout_acceleration(&config, None).map(|acceleration| &acceleration.provider),
            Some(&ExecutionProviderType::CoreMl)
        );
    }

    /// Regression test for GH#1358: `pages[].content` is a per-page assembly
    /// built independently of the joined document text (see
    /// `extract_text_and_metadata`'s own page split in `pdf/native/text.rs`),
    /// so a fix that only reorders the joined text — leaving this wiring
    /// out — cannot repair rotated-text scrambling reported through the
    /// per-page API. This asserts each `PageContent::content` takes the
    /// reordered per-page text (here, a rotated run reassembled by
    /// `assemble_reading_order_text` in a prior pass), not the original
    /// scrambled text produced by `extract_text_and_metadata`.
    #[cfg(feature = "layout-detection")]
    #[test]
    fn should_patch_page_content_with_reordered_text_not_leave_it_scrambled() {
        use crate::types::PageContent;

        let mut page_contents = Some(vec![
            PageContent {
                page_number: 1,
                content: "the meet only need oil Engine".to_string(),
                tables: Vec::new(),
                image_indices: Vec::new(),
                hierarchy: None,
                is_blank: Some(false),
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
                image_preprocessing: None,
            },
            PageContent {
                page_number: 2,
                content: "stale second-page text".to_string(),
                tables: Vec::new(),
                image_indices: Vec::new(),
                hierarchy: None,
                is_blank: Some(false),
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
                image_preprocessing: None,
            },
        ]);
        let reordered_per_page = vec![
            "Engine oil need only meet the".to_string(),
            "reordered second-page text".to_string(),
        ];

        super::apply_reordered_text_to_page_contents(&mut page_contents, reordered_per_page);

        let pages = page_contents.expect("page_contents must stay Some");
        assert_eq!(
            pages[0].content, "Engine oil need only meet the",
            "page 1 content must take the reordered text, not the scrambled original"
        );
        assert_eq!(
            pages[1].content, "reordered second-page text",
            "page 2 content must also be patched, independent of page 1"
        );
        assert_eq!(pages[0].page_number, 1, "page identity must be preserved");
        assert_eq!(pages[1].page_number, 2, "page identity must be preserved");
    }

    /// `page_contents == None` (per-page tracking disabled) must be a no-op,
    /// not a panic.
    #[cfg(feature = "layout-detection")]
    #[test]
    fn should_leave_none_page_contents_untouched() {
        let mut page_contents: Option<Vec<crate::types::PageContent>> = None;

        super::apply_reordered_text_to_page_contents(&mut page_contents, vec!["ignored".to_string()]);

        assert!(page_contents.is_none(), "None page_contents must stay None");
    }

    #[cfg(feature = "layout-detection")]
    fn layout_spacing_pdf() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let mut kids = Vec::new();
        for number in 1..=2 {
            let stream = format!(
                "BT /F1 11 Tf 72 700 Td (Page {number} starts here.) Tj ET\n\
                 BT /F1 11 Tf 72 684 Td (A separate body line.) Tj ET\n\
                 BT /F1 11 Tf 72 620 Td (Model) Tj ET\n\
                 BT /F1 11 Tf 200 620 Td (Recall) Tj ET\n\
                 BT /F1 11 Tf 330 620 Td (Precision) Tj ET\n\
                 BT /F1 11 Tf 460 620 Td (Latency) Tj ET\n\
                 BT /F1 11 Tf 72 602 Td (alpha) Tj ET\n\
                 BT /F1 11 Tf 200 602 Td (0.91) Tj ET\n\
                 BT /F1 11 Tf 330 602 Td (0.88) Tj ET\n\
                 BT /F1 11 Tf 460 602 Td (12ms) Tj ET"
            );
            let content = document.add_object(Stream::new(dictionary! {}, stream.into_bytes()));
            let page = document.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages_id, "Contents" => content,
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            });
            kids.push(Object::Reference(page));
        }
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Count" => 2, "Kids" => kids }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("layout spacing PDF must serialize");
        bytes
    }

    /// One page of two lines with a push button between them.
    #[cfg(feature = "layout-detection")]
    fn button_between_lines_pdf() -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.6");
        let pages_id = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let resources = dictionary! { "Font" => dictionary! { "F1" => font } };
        let lines = "BT /F1 10 Tf 60 720 Td (The line above the button.) Tj ET\n\
                     BT /F1 10 Tf 60 600 Td (The line below the button.) Tj ET";
        let content = document.add_object(Stream::new(dictionary! {}, lines.into()));
        let appearance = document.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "Resources" => resources.clone(),
                "BBox" => vec![0.into(), 0.into(), 160.into(), 24.into()],
            },
            "BT /F1 10 Tf 8 8 Td (Show details) Tj ET".into(),
        ));
        let button = document.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Widget", "FT" => "Btn", "Ff" => 65536, "F" => 4,
            "T" => Object::string_literal("b"),
            "Rect" => vec![60.into(), 650.into(), 220.into(), 674.into()],
            "AP" => dictionary! { "N" => appearance },
        });
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content, "Resources" => resources,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Annots" => vec![Object::Reference(button)],
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()] }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("button PDF must serialize");
        bytes
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn a_failed_reading_order_reordering_is_reported_as_a_processing_warning() {
        let mut doc =
            crate::pdf::native::NativeDocument::open_bytes(&button_between_lines_pdf()).expect("button PDF must open");
        let config = ExtractionConfig {
            pdf_options: Some(crate::core::config::PdfConfig {
                reading_order: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        // Two pages of hints for a one-page document makes the reordering fail. ~keep
        let hints = [Vec::new(), Vec::new()];

        let result = super::extract_all_from_native_document(
            &mut doc,
            &config,
            &[],
            false,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
            &mut Default::default(),
            super::NativeLayoutInput {
                hints: Some(&hints),
                images: None,
                results: None,
                acceleration: None,
                region_text: None,
            },
        )
        .expect("a failed reordering must not fail the extraction");

        let native_text = result.text;
        assert!(native_text.contains("The line above the button."), "{native_text}");
        assert!(native_text.contains("The line below the button."), "{native_text}");
        let warnings: Vec<&str> = result
            .warnings
            .iter()
            .filter(|warning| warning.source == "pdf_reading_order")
            .map(|warning| warning.message.as_ref())
            .collect();
        assert_eq!(
            warnings,
            [
                "reading-order reordering failed: Parsing error: reading-order reordering: layout hints count (2) \
                 != page count (1); the native text extraction order was kept"
            ]
        );
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn should_keep_a_button_caption_in_selected_layout_order() {
        use crate::pdf::native::{NativeDocument, text::PageMarginFractions};
        use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};

        let mut doc = NativeDocument::open_bytes(&button_between_lines_pdf()).expect("button PDF must open");
        let margins = PageMarginFractions { top: 0.0, bottom: 0.0 };
        let hints = [vec![LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.9,
            left: 50.0,
            bottom: 590.0,
            right: 560.0,
            top: 740.0,
        }]];
        let (content, _, _) =
            super::apply_reading_order_reordering(&mut doc, "", &hints, None, margins, None, None).unwrap();

        let at = |needle: &str| content.find(needle).unwrap_or_else(|| panic!("{needle}: {content}"));
        assert_eq!(content.matches("Show details").count(), 1, "{content}");
        assert!(
            at("above") < at("Show details") && at("Show details") < at("below"),
            "{content}"
        );
    }

    #[cfg(feature = "layout-detection")]
    #[test]
    fn should_preserve_body_and_table_separators_in_selected_layout_order() {
        use crate::pdf::native::{NativeDocument, text::PageMarginFractions};
        use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};

        let hint = |class_name, bottom, top| LayoutHint {
            class_name,
            confidence: 0.9,
            left: 70.0,
            bottom,
            right: 550.0,
            top,
        };
        let page_hints = vec![
            hint(LayoutHintClass::Text, 680.0, 730.0),
            hint(LayoutHintClass::Table, 590.0, 640.0),
        ];
        let mut doc = NativeDocument::open_bytes(&layout_spacing_pdf()).expect("layout spacing PDF must open");
        let margins = PageMarginFractions { top: 0.0, bottom: 0.0 };
        let hints = [page_hints.clone(), page_hints];
        let legacy = super::apply_reading_order_reordering(&mut doc, "", &hints, None, margins, None, None).unwrap();
        let mut selection = crate::core::layout_pages::LayoutPageSelection::new(vec![2]);
        let collector = crate::core::layout_pages::RegionTextCollector::default();
        selection.region_text = Some(collector.clone());
        let layout = crate::core::layout_pages::RegionTextLayout {
            selection,
            detector_classes: vec![
                Vec::new(),
                vec![crate::layout::LayoutClass::Text, crate::layout::LayoutClass::Table],
            ],
        };
        let (content, boundaries, pages) =
            super::apply_reading_order_reordering(&mut doc, "", &hints, None, margins, Some(&layout), None)
                .expect("layout order must assemble both pages");
        assert_eq!(legacy.0, content);
        assert_eq!(legacy.2, pages);
        assert_eq!(
            serde_json::to_value(legacy.1).unwrap(),
            serde_json::to_value(&boundaries).unwrap()
        );

        let evidence = collector.lock();
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].page_number, 2);
        assert_eq!(evidence[0].fingerprint, blake3::hash(pages[1].as_bytes()));
        assert_eq!(
            evidence[0]
                .regions
                .iter()
                .map(|(region, range)| { (region.class_name.as_str(), pages[1].get(range.clone()).unwrap()) })
                .collect::<Vec<_>>(),
            [
                ("text", "Page 2 starts here.\nA separate body line."),
                ("table", "Model Recall Precision Latency\n\nalpha 0.91 0.88 12ms"),
            ]
        );

        assert_eq!(pages.len(), 2);
        assert_eq!(boundaries.len(), 2);
        for (index, (page, boundary)) in pages.iter().zip(&boundaries).enumerate() {
            assert_eq!(boundary.page_number as usize, index + 1);
            assert_eq!(&content[boundary.byte_start..boundary.byte_end], page);
            assert_eq!(
                page.lines().filter(|line| !line.is_empty()).collect::<Vec<_>>(),
                [
                    format!("Page {} starts here.", index + 1).as_str(),
                    "A separate body line.",
                    "Model Recall Precision Latency",
                    "alpha 0.91 0.88 12ms",
                ]
            );
        }
    }

    /// Boundaries produced alongside reordered text must index it exactly:
    /// char-boundary-valid offsets whose slice is the page's text, with the
    /// `"\n\n"` separators belonging to no page.
    #[cfg(feature = "layout-detection")]
    #[test]
    fn test_join_pages_with_boundaries_multibyte() {
        let pages = vec![
            "CLASSIFICATION • Classification: SECRET".to_string(),
            "second — page's text with curly \u{201c}quotes\u{201d}".to_string(),
            String::new(),
            "final page".to_string(),
        ];
        let (content, boundaries) = super::join_pages_with_boundaries(&pages, None);
        assert_eq!(content, pages.join("\n\n"));
        assert_eq!(boundaries.len(), pages.len());
        for (i, b) in boundaries.iter().enumerate() {
            assert_eq!(b.page_number, i as u32 + 1);
            assert!(content.is_char_boundary(b.byte_start));
            assert!(content.is_char_boundary(b.byte_end));
            assert_eq!(&content[b.byte_start..b.byte_end], pages[i]);
        }
    }

    /// With `insert_page_markers` on, the reordered rebuild must emit the same
    /// rendered markers as initial extraction: one before each page, outside
    /// the page's byte range.
    #[cfg(feature = "layout-detection")]
    #[test]
    fn test_join_pages_with_boundaries_page_markers() {
        let pages = vec!["first • page".to_string(), "second page".to_string()];
        let page_config = crate::core::config::PageConfig {
            insert_page_markers: true,
            marker_format: "\n\n<!-- PAGE {page_num} -->\n\n".to_string(),
            ..Default::default()
        };
        let (content, boundaries) = super::join_pages_with_boundaries(&pages, Some(&page_config));
        assert_eq!(
            content,
            "\n\n<!-- PAGE 1 -->\n\nfirst • page\n\n<!-- PAGE 2 -->\n\nsecond page"
        );
        for (i, b) in boundaries.iter().enumerate() {
            assert_eq!(
                &content[b.byte_start..b.byte_end],
                pages[i],
                "markers stay outside page ranges"
            );
        }
    }

    #[test]
    fn test_bounding_box_coordinate_conversion() {
        let page_height = 800.0_f64;

        let img_left = 50.0_f64;
        let img_top = 100.0_f64;
        let img_right = 300.0_f64;
        let img_bottom = 150.0_f64;

        let bbox = crate::types::BoundingBox {
            x0: img_left,
            y0: page_height - img_bottom,
            x1: img_right,
            y1: page_height - img_top,
        };

        assert_eq!(bbox.x0, 50.0);
        assert_eq!(bbox.y0, 650.0);
        assert_eq!(bbox.x1, 300.0);
        assert_eq!(bbox.y1, 700.0);
        assert!(bbox.y1 > bbox.y0);
    }

    #[test]
    fn test_bounding_box_coordinate_conversion_different_scales() {
        let page_height = 1000.0_f64;

        let img_left = 100.0_f64;
        let img_top = 50.0_f64;
        let img_right = 600.0_f64;
        let img_bottom = 400.0_f64;

        let bbox = crate::types::BoundingBox {
            x0: img_left,
            y0: page_height - img_bottom,
            x1: img_right,
            y1: page_height - img_top,
        };

        assert_eq!(bbox.x0, 100.0);
        assert_eq!(bbox.y0, 600.0);
        assert_eq!(bbox.x1, 600.0);
        assert_eq!(bbox.y1, 950.0);
        assert_eq!(bbox.y1 - bbox.y0, 350.0);
    }

    #[test]
    fn test_bounding_box_coordinate_conversion_preserves_width() {
        let page_height = 595.0_f64;

        let img_left = 72.0_f64;
        let img_right = 522.0_f64;
        let img_top = 36.0_f64;
        let img_bottom = 300.0_f64;

        let bbox = crate::types::BoundingBox {
            x0: img_left,
            y0: page_height - img_bottom,
            x1: img_right,
            y1: page_height - img_top,
        };

        let expected_width = img_right - img_left;
        let actual_width = bbox.x1 - bbox.x0;
        assert_eq!(actual_width, expected_width);
        assert_eq!(actual_width, 450.0);
    }

    #[test]
    fn test_bounding_box_serialization_round_trip() {
        let original = crate::types::BoundingBox {
            x0: 10.5,
            y0: 20.25,
            x1: 100.75,
            y1: 200.5,
        };

        let json = serde_json::to_string(&original).unwrap();
        let deserialized: crate::types::BoundingBox = serde_json::from_str(&json).unwrap();

        assert_eq!(original, deserialized);
        assert_eq!(deserialized.x0, 10.5);
        assert_eq!(deserialized.y0, 20.25);
        assert_eq!(deserialized.x1, 100.75);
        assert_eq!(deserialized.y1, 200.5);
    }
}

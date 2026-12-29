//! Reconciles the native read of a PDF with its OCR reads and builds the document from both.

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use super::PdfDocumentOrigin;
#[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
use super::layout_rasters_read_after_routing;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use super::native_routing::OcrRoutingState;
use super::page_model::{MarkdownLayout, NativeExtraction};
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
use super::picture_layer;
#[cfg(all(
    test,
    feature = "layout-detection",
    feature = "ocr",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
use super::raster_pruning_tests;
use super::{NativeBlockingOutput, TruncatedPages, extraction, native_finalize, prefix_warning, unmapped_glyphs};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use super::{
    accepted_mixed_ocr_coordinate_frames, accepted_mixed_ocr_elements, assign_tables_and_images_to_pages,
    attach_pdf_ocr_confidence, attach_pdf_preprocessing_metadata, boundaries_for_ocr_output, flat_pdf_document,
    merge_mixed_ocr_tables, ocr, select_native_pdf_document,
};
#[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
use super::{assign_tables_and_images_to_pages, select_native_pdf_document};
use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::types::ExtractionMethod;
use crate::types::internal::{ElementSource, InternalDocument};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use ocr_frame::move_ocr_boxes_to_user_space;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) mod ocr_frame;
mod representation;
#[cfg(all(feature = "ocr", feature = "tokio-runtime", not(target_arch = "wasm32")))]
pub(super) mod span_edit;
mod table_continuation;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod table_read_repair;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
mod table_replacement;

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use representation::attach_tables_of_unread_pages;
use representation::inject_unrepresented_form_field_elements;
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(super) use representation::take_if_represented;
#[cfg(any(
    feature = "ocr",
    feature = "ocr-pipeline",
    all(test, feature = "liter-llm", feature = "layout-detection")
))]
pub(super) use representation::token_multiset;
pub(super) use representation::{attach_unrepresented_tables, inject_unrepresented_table_elements};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use table_replacement::merge_structured_pages_replacing_tables;
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) use table_replacement::replace_tables_with_ocr_output;

/// The page content the merge steps rewrite, from the native read to the assignment of tables to pages.
struct PageContentState {
    text: String,
    extraction_method: ExtractionMethod,
    tables: Vec<crate::types::Table>,
    page_contents: Option<Vec<crate::types::PageContent>>,
    boundaries: Option<Vec<crate::types::PageBoundary>>,
    native_document: Option<InternalDocument>,
    annotation_text_fallback: Option<extraction::AnnotationTextFallback>,
    images: Option<Vec<crate::types::ExtractedImage>>,
    #[cfg_attr(not(feature = "layout-detection"), allow(dead_code))]
    layout: MarkdownLayout,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    routing: OcrRoutingState,
    /// Whether `tables` is the list a whole-document OCR read produced.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    tables_from_ocr: bool,
    /// The boundaries of `text` once the OCR replacements have moved the native offsets.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    selector_boundaries: Option<Vec<crate::types::PageBoundary>>,
}

/// The document selected from the reads, with what the later steps need to know about the selection.
struct SelectedDocument {
    doc: InternalDocument,
    is_structured: bool,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    origin: PdfDocumentOrigin,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    backend_metadata: ahash::AHashMap<std::borrow::Cow<'static, str>, serde_json::Value>,
}

/// Which of the document's tables an OCR or VLM read produced.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
struct OcrTables {
    every_table: bool,
    pages: std::collections::HashSet<u32>,
    source: ElementSource,
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
impl OcrTables {
    /// The read that produced a table of `page`.
    fn source_of(&self, page: u32) -> ElementSource {
        if self.every_table || self.pages.contains(&page) {
            self.source
        } else {
            ElementSource::Native
        }
    }
}

/// What [`attach_assets`] adds to the selected document.
struct DocumentAssets<'a> {
    images: Option<Vec<crate::types::ExtractedImage>>,
    annotations: Option<Vec<crate::types::PdfAnnotation>>,
    bookmark_uris: Vec<crate::types::ExtractedUri>,
    revisions: Option<Vec<crate::types::DocumentRevision>>,
    #[cfg(feature = "tokio-runtime")]
    attachments: crate::pdf::embedded_files::AttachmentSources,
    final_pages: Option<Vec<crate::types::PageContent>>,
    placed_text: crate::pdf::native::placed_additions::PlacedText,
    coordinate_frames: Vec<crate::types::PdfPageCoordinateFrame>,
    extraction_method: ExtractionMethod,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    ocr_text_pages: &'a [u32],
    /// The pages that print a read beside pictures that keep their own.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    read_beside_pictures: &'a [u32],
    /// The pages that OCR reads without their native glyphs, so without the text placed on them.
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    textless: &'a [u32],
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    lifetime: std::marker::PhantomData<&'a ()>,
}

/// What [`finish_document`] takes from the native pass.
struct DocumentTail<'a> {
    #[cfg_attr(
        not(all(feature = "formula-recognition", feature = "layout-detection")),
        allow(dead_code)
    )]
    content: &'a bytes::Bytes,
    diagrams: Vec<crate::types::diagram::DiagramGraph>,
    truncated_pages: Option<TruncatedPages>,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    #[cfg_attr(not(all(feature = "liter-llm", feature = "layout-detection")), allow(dead_code))]
    ocr_text_pages: &'a [u32],
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    image_gap: crate::extraction::image_ocr::pdf_gap::Published,
    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    read_beside_pictures: &'a [u32],
}

/// Runs the merge steps, in order, on the native read and on what the OCR routes produced.
pub(super) async fn build_document(
    config: &ExtractionConfig,
    mime_type: &str,
    native_output: NativeBlockingOutput,
    layout: MarkdownLayout,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] routing: OcrRoutingState,
    text: String,
    extraction_method: ExtractionMethod,
) -> Result<InternalDocument> {
    let NativeBlockingOutput {
        source,
        truncated_pages,
        #[cfg(feature = "tokio-runtime")]
        attachments,
        extraction: native,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        image_gap,
        bookmark_uris,
        pdf_revisions,
        diagrams,
        placed_text,
        ..
    } = native_output;
    let content = &source;
    let NativeExtraction {
        metadata: mut pdf_metadata,
        text: _,
        tables,
        page_contents,
        boundaries,
        document,
        annotation_text_fallback,
        annotations,
        images,
        form_fields,
        warnings: mut extraction_warnings,
        page_labels,
        coordinate_frames,
        #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
        outlined_ocr_pages,
        #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
            outlined_ocr_pages: _,
        hidden_form_fields,
    } = native;
    let mut state = PageContentState {
        text,
        extraction_method,
        tables,
        page_contents,
        boundaries,
        native_document: document,
        annotation_text_fallback,
        images,
        layout,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        routing,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        tables_from_ocr: false,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        selector_boundaries: None,
    };

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    render_accepted_mixed_pages(&mut state, config);
    strip_lost_glyphs_and_select_tables(&mut state, config);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let (ocr_text_pages, image_preprocessing) = apply_ocr_to_pages(&mut state, &mut pdf_metadata, config);
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let image_preprocessing = None;
    apply_annotation_fallback(&mut state, &mut pdf_metadata, config);
    let final_pages = assign_page_tables(&mut state);
    let lost_glyphs = remap_boundaries(&mut state, &mut pdf_metadata, config);
    let mut doc = finalize_selection(
        &mut state,
        config,
        mime_type,
        &coordinate_frames,
        SelectionInputs {
            pdf_metadata,
            extraction_warnings: &mut extraction_warnings,
            page_labels,
            image_preprocessing,
            lost_glyphs,
            form_fields,
            hidden_form_fields,
        },
    );
    // The pages that only the measure of uncovered marks sends and whose read the page prints. ~keep
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let read_beside_pictures: Vec<u32> = {
        let read = state.routing.results_map.as_ref();
        let is_read = |page: &u32| read.is_some_and(|read| read.contains_key(page));
        outlined_ocr_pages.uncovered.iter().copied().filter(is_read).collect()
    };
    // Before the pages copy their tables from the document. ~keep
    table_continuation::link_continued_tables(
        &mut doc,
        &coordinate_frames,
        state.extraction_method,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        &ocr_text_pages,
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        &[],
    );
    attach_assets(
        &mut doc,
        config,
        DocumentAssets {
            images: state.images.take(),
            annotations,
            bookmark_uris,
            revisions: pdf_revisions,
            #[cfg(feature = "tokio-runtime")]
            attachments,
            final_pages,
            placed_text,
            coordinate_frames,
            extraction_method: state.extraction_method,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_text_pages: &ocr_text_pages,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            read_beside_pictures: &read_beside_pictures,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            textless: &outlined_ocr_pages.textless,
            #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
            lifetime: std::marker::PhantomData,
        },
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        &mut state.routing,
    )
    .await;

    finish_document(
        doc,
        config,
        &mut state,
        DocumentTail {
            content,
            diagrams,
            truncated_pages,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_text_pages: &ocr_text_pages,
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            image_gap,
            #[cfg(all(
                feature = "pdf",
                feature = "ocr",
                feature = "tokio-runtime",
                not(target_arch = "wasm32")
            ))]
            read_beside_pictures: &read_beside_pictures,
        },
    )
    .await
}

/// Inputs consumed when selecting and finalizing the reconciled document.
struct SelectionInputs<'a> {
    pdf_metadata: crate::pdf::metadata::PdfExtractionMetadata,
    extraction_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    page_labels: Option<Vec<String>>,
    image_preprocessing: Option<crate::types::ImagePreprocessingMetadata>,
    lost_glyphs: usize,
    form_fields: Vec<crate::types::PdfFormField>,
    hidden_form_fields: std::collections::HashSet<usize>,
}

/// Select the document, apply its metadata and attach content not represented by the selection.
fn finalize_selection(
    state: &mut PageContentState,
    config: &ExtractionConfig,
    mime_type: &str,
    coordinate_frames: &[crate::types::PdfPageCoordinateFrame],
    inputs: SelectionInputs<'_>,
) -> InternalDocument {
    let SelectionInputs {
        pdf_metadata,
        extraction_warnings,
        page_labels,
        image_preprocessing,
        lost_glyphs,
        form_fields,
        hidden_form_fields,
    } = inputs;
    let mut selected = select_document(state, mime_type, config, coordinate_frames);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let rejected_text_layer_pages: ahash::AHashSet<u32> = {
        let specific = &pdf_metadata.pdf_specific;
        specific
            .fabricated_text_pages
            .iter()
            .flatten()
            .chain(specific.implausible_text_pages.iter().flatten())
            .chain(state.routing.refused_layer_pages.iter())
            .copied()
            .collect()
    };
    finalize_metadata(
        &mut selected.doc,
        config,
        native_finalize::DocumentWarningSources {
            lost_glyphs,
            pdf_extraction_warnings: extraction_warnings,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_fallback_warnings: &mut state.routing.fallback_warnings,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_page_failures: &mut state.routing.page_failures,
            #[cfg(all(feature = "pdf", feature = "layout-detection"))]
            markdown_layout_warning: state.layout.warning.take(),
            #[cfg(all(feature = "pdf", feature = "layout-detection"))]
            markdown_layout_glyph_drop_warnings: std::mem::take(&mut state.layout.glyph_drop_warnings),
        },
        native_finalize::DocumentMetadataInputs {
            pdf_metadata,
            output_format: None,
            image_preprocessing,
            used_ocr: state.extraction_method.used_ocr(),
            extraction_method: state.extraction_method,
            pdf_page_labels: page_labels,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_backend_additional_metadata: std::mem::take(&mut selected.backend_metadata),
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            ocr_coordinate_frames: std::mem::take(&mut state.routing.coordinate_frames),
        },
        #[cfg(feature = "layout-detection")]
        state.layout.gate_decisions.as_deref(),
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        std::mem::take(&mut state.routing.layout_gate_audit),
    );
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let ocr_tables = ocr_tables(state, config);
    attach_unrepresented_content(
        &mut selected,
        std::mem::take(&mut state.tables),
        form_fields,
        &hidden_form_fields,
        config,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        &ocr_tables,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        &state.routing,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        &rejected_text_layer_pages,
    );

    selected.doc
}

/// Reads the formula and VLM regions, records the page limit, accounts the text against the limits and
/// publishes what image OCR needs from the text layer.
async fn finish_document(
    mut doc: InternalDocument,
    config: &ExtractionConfig,
    #[cfg_attr(
        not(all(
            feature = "layout-detection",
            any(feature = "formula-recognition", feature = "liter-llm")
        )),
        allow(unused_variables)
    )]
    state: &mut PageContentState,
    tail: DocumentTail<'_>,
) -> Result<InternalDocument> {
    #[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
    native_finalize::recognize_native_formulas(
        &mut doc,
        config,
        tail.content,
        state.layout.images.as_deref().zip(state.layout.detections.as_deref()),
        &mut state.routing.mixed_formula_layout_inputs,
        state.layout.acceleration_override.clone(),
    )
    .await?;

    doc.diagrams = tail.diagrams;

    tracing::debug!(
        elements = doc.elements.len(),
        tables = doc.tables.len(),
        has_pages = doc.prebuilt_pages.is_some(),
        diagrams = doc.diagrams.len(),
        "InternalDocument finalized (native path)"
    );

    #[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
    inject_region_answers(
        &mut doc,
        config,
        &state.layout,
        state.extraction_method,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        tail.ocr_text_pages,
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        &[],
    )
    .await;

    record_truncated_pages(&mut doc, tail.truncated_pages);
    native_finalize::account_document_text(&doc, config)?;
    if let Some(filter) = config.content_filter.as_ref() {
        doc.mark_retained_furniture_for_render(filter.include_headers, filter.include_footers);
    }

    #[cfg(all(
        feature = "pdf",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    {
        // A page of a mixed document that OCR did not read still prints its layer beside its
        // pictures, so the layer words go out for that document too. ~keep
        // A page that prints a read beside its pictures has that read as the layer of the pictures. ~keep
        let mut layer_words = tail.image_gap.layer_words;
        layer_words.extend(crate::extraction::image_ocr::layer_words::printed_words_under_pictures(
            &doc,
            tail.read_beside_pictures,
            state.routing.structured_pages.as_ref(),
        ));
        let published = match state.extraction_method {
            ExtractionMethod::Native => crate::extraction::image_ocr::pdf_gap::Published {
                layer_words,
                ..tail.image_gap
            },
            _ => crate::extraction::image_ocr::pdf_gap::Published {
                layer_words,
                ..Default::default()
            },
        };
        crate::extraction::image_ocr::pdf_gap::publish(published);
    }
    Ok(doc)
}

#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
async fn inject_region_answers(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    layout: &MarkdownLayout,
    extraction_method: ExtractionMethod,
    ocr_text_pages: &[u32],
) {
    if native_finalize::inject_vlm_region_results(
        doc,
        config,
        layout.images.as_deref(),
        layout.hints.as_deref(),
        layout.detections.as_deref(),
    )
    .await
    {
        native_finalize::reconcile_region_answer_pages(doc, extraction_method, ocr_text_pages);
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn render_accepted_mixed_pages(state: &mut PageContentState, config: &ExtractionConfig) {
    if let (Some(bounds), Some(replacements), Some(documents)) = (
        state.boundaries.as_deref(),
        state.routing.results_map.as_mut(),
        state.routing.structured_pages.as_ref(),
    ) {
        ocr::render_mixed_plain_pages(
            state.extraction_method,
            &mut state.text,
            bounds,
            replacements,
            documents,
            &config.output_format,
        );
    }
}

/// Strips the lost-glyph markers, releases the layout rasters that no later step reads and lets the
/// tables of a whole-document OCR read replace the native ones.
fn strip_lost_glyphs_and_select_tables(
    state: &mut PageContentState,
    #[cfg_attr(
        not(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline"))),
        allow(unused_variables)
    )]
    config: &ExtractionConfig,
) {
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if let Some(document) = state.native_document.as_mut() {
        table_read_repair::repair_tables_from_reads(&mut state.tables, &mut document.tables, &state.routing);
    } else {
        table_read_repair::repair_tables_from_reads(&mut state.tables, &mut [], &state.routing);
    }
    native_finalize::strip_native_lost_glyphs(&mut state.page_contents, &mut state.tables, &mut state.native_document);

    #[cfg(all(
        feature = "pdf",
        feature = "layout-detection",
        any(feature = "ocr", feature = "ocr-pipeline"),
        any(feature = "formula-recognition", feature = "liter-llm")
    ))]
    if let Some((images, detections, acceleration)) = state.layout.native_only.take() {
        state.layout.images = images;
        state.layout.detections = detections;
        #[cfg(feature = "formula-recognition")]
        {
            state.layout.acceleration_override = acceleration;
        }
        #[cfg(not(feature = "formula-recognition"))]
        let _ = acceleration;
    }

    #[cfg(all(
        test,
        feature = "layout-detection",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    let held_before_release = raster_pruning_tests::real_rasters(state.layout.images.as_deref());
    #[cfg(all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-pipeline")))]
    if !layout_rasters_read_after_routing(config) {
        state.layout.images.take();
    }
    #[cfg(all(
        test,
        feature = "layout-detection",
        feature = "ocr",
        feature = "tokio-runtime",
        not(target_arch = "wasm32")
    ))]
    raster_pruning_tests::record_rasters_after_routing(held_before_release, state.layout.images.as_deref());

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    // Full-document OCR is authoritative for tables when it produced
    // them. The structured OCR document already contains the same table
    // values, so later document assembly must not inject them a second
    // time. ~keep
    {
        state.tables_from_ocr = !state.routing.tables.is_empty();
        replace_tables_with_ocr_output(&mut state.tables, std::mem::take(&mut state.routing.tables));
    }
}

/// Returns the pages whose content came from an accepted OCR read, and the preprocessing of the
/// document's image.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn apply_ocr_to_pages(
    state: &mut PageContentState,
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
    config: &ExtractionConfig,
) -> (Vec<u32>, Option<crate::types::ImagePreprocessingMetadata>) {
    let ocr_text_pages = native_finalize::apply_ocr_to_page_contents(
        config,
        native_finalize::OcrPageSources {
            page_texts: state.routing.page_texts.as_deref(),
            document_page_texts: state.routing.document_page_texts.as_deref(),
            results_map: state.routing.results_map.as_ref(),
        },
        &mut state.page_contents,
        pdf_metadata,
    );
    let image_preprocessing =
        attach_pdf_preprocessing_metadata(&mut state.page_contents, &state.routing.preprocessing_by_page);
    attach_pdf_ocr_confidence(&mut state.page_contents, &state.routing.confidence_by_page);
    (ocr_text_pages, image_preprocessing)
}

fn apply_annotation_fallback(
    state: &mut PageContentState,
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
    config: &ExtractionConfig,
) {
    if let Some(annotation_text_fallback) = state.annotation_text_fallback.as_ref() {
        extraction::apply_annotation_text_fallback(
            annotation_text_fallback,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            state
                .routing
                .document_page_texts
                .as_deref()
                .or(state.routing.page_texts.as_deref()),
            #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
            None,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            state.routing.results_map.as_ref(),
            #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
            None,
            #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
            (state.extraction_method == ExtractionMethod::Ocr),
            #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
            false,
            extraction::AnnotationFallbackTarget {
                text: &mut state.text,
                page_contents: &mut state.page_contents,
                boundaries: &mut state.boundaries,
                pdf_metadata,
                page_config: config.pages.as_ref(),
            },
        );
    }
}

/// Returns the pages with their tables and images.
fn assign_page_tables(state: &mut PageContentState) -> Option<Vec<crate::types::PageContent>> {
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if state.extraction_method == ExtractionMethod::Mixed
        && let Some(ref accepted_pages) = state.routing.structured_pages
    {
        merge_mixed_ocr_tables(&mut state.tables, accepted_pages);
    }

    // OCR tables are numbered from one on their own page. Restore that after the page tables
    // have been merged and deduplicated, so a layout table and a backend table on one page do
    // not leave the survivor with `table-2`. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if state.extraction_method.used_ocr() {
        let mut per_page: ahash::AHashMap<u32, usize> = ahash::AHashMap::new();
        let ocr_pages = state.routing.structured_pages.as_ref();
        for table in &mut state.tables {
            if table.table_id.is_none() {
                continue;
            }
            let ocr_page = state.extraction_method == ExtractionMethod::Ocr
                || ocr_pages.is_some_and(|pages| pages.contains_key(&table.page_number));
            if ocr_page {
                let next = per_page.entry(table.page_number).or_default();
                *next += 1;
                table.table_id = Some(format!("table-{next}"));
            }
        }
    }

    assign_tables_and_images_to_pages(
        state.page_contents.take(),
        &state.tables,
        state.images.as_deref().unwrap_or(&[]),
    )
}

/// Moves the page boundaries onto the merged text and returns the number of lost glyphs stripped from it.
fn remap_boundaries(
    state: &mut PageContentState,
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(unused_variables))] config: &ExtractionConfig,
) -> usize {
    // `boundaries` index the NATIVE text; on the mixed path the OCR replacements have
    // already shifted every later offset, so re-map before handing them to the document
    // selector or page tagging would attribute content to the wrong page. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    {
        state.selector_boundaries = if state.annotation_text_fallback.is_some() {
            state.boundaries.clone()
        } else {
            boundaries_for_ocr_output(
                state.extraction_method,
                &state.text,
                state.boundaries.as_deref(),
                state.routing.results_map.as_ref(),
                state
                    .routing
                    .document_page_texts
                    .as_deref()
                    .or(state.routing.page_texts.as_deref()),
                config,
            )
        };
    }
    // The whole-document OCR route cleans and counts restored native fragments before joining them. ~keep
    let lost_glyphs = if state.extraction_method == ExtractionMethod::Ocr {
        0
    } else {
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let page_boundaries = state.selector_boundaries.as_mut();
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        let page_boundaries = state.boundaries.as_mut();
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        let ocr_pages: Vec<u32> = state
            .routing
            .results_map
            .iter()
            .flat_map(|replaced| replaced.keys().copied())
            .collect();
        #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
        let ocr_pages: Vec<u32> = Vec::new();
        unmapped_glyphs::strip_text(&mut state.text, page_boundaries, &ocr_pages)
    };
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if let Some(ref mut page_structure) = pdf_metadata.page_structure {
        page_structure.boundaries = state.selector_boundaries.clone().unwrap_or_default();
    }
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    if lost_glyphs > 0
        && let Some(ref mut page_structure) = pdf_metadata.page_structure
    {
        page_structure.boundaries = state.boundaries.clone().unwrap_or_default();
    }
    lost_glyphs
}

fn select_document(
    state: &mut PageContentState,
    mime_type: &str,
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(unused_variables))] config: &ExtractionConfig,
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-pipeline")), allow(unused_variables))]
    frames: &[crate::types::PdfPageCoordinateFrame],
) -> SelectedDocument {
    // Before the pictures put their text into the structure: every read then goes into the flat text. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if state.routing.structure_omits_native_text {
        state.native_document = None;
    }
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let selector_replacements = state.routing.results_map.as_ref();
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let filtered_replacements;
    #[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
    let selector_replacements = if state.routing.picture_pages.is_empty() {
        selector_replacements
    } else {
        // Tagged around the call, which puts the text of the picture rasters into the document. ~keep
        if let Some(document) = state.native_document.as_mut() {
            document.tag_untagged_sources(ElementSource::Native);
        }
        filtered_replacements = picture_layer::unapplied_replacements(
            state.native_document.as_mut(),
            &state.routing.picture_pages,
            selector_replacements,
        );
        if state.extraction_method == ExtractionMethod::Native
            && let (Some(document), Some(unapplied)) = (state.native_document.as_mut(), filtered_replacements.as_ref())
        {
            ocr::merge_ocr_pages_into_internal_document(document, unapplied);
        }
        if let Some(document) = state.native_document.as_mut() {
            document.tag_untagged_sources(ElementSource::Ocr);
        }
        filtered_replacements.as_ref()
    };
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let (mut doc, document_origin, document_is_structured) = select_pdf_document(
        state.extraction_method,
        &state.text,
        mime_type,
        state.native_document.take(),
        state.routing.internal_doc.take(),
        selector_replacements,
        state.routing.structured_pages.as_ref(),
        state.selector_boundaries.as_deref(),
        &config.output_format,
    );
    // The flat text holds no table, so the tables of the pages that keep their layer are put in. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let document_is_structured = document_is_structured && !state.routing.structure_omits_native_text;
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    move_ocr_boxes_to_user_space(&mut doc, frames);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if ocr_element_source(state.extraction_method, config) == ElementSource::Vlm {
        for element in &mut doc.elements {
            element.source = Some(ElementSource::Vlm);
        }
    }
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if state.extraction_method == ExtractionMethod::Mixed
        && let Some(ref accepted_pages) = state.routing.structured_pages
    {
        state.routing.elements = accepted_mixed_ocr_elements(accepted_pages);
        state.routing.coordinate_frames = accepted_mixed_ocr_coordinate_frames(accepted_pages);
    }
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let (mut doc, document_is_structured) = select_native_pdf_document(
        &state.text,
        mime_type,
        state.native_document.take(),
        state.boundaries.as_deref(),
    );
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    doc.tag_untagged_sources(ElementSource::Native);
    // #1575: `doc.metadata` is fully replaced by a fresh `Metadata { .. }` literal below
    // (native/mixed extraction never populates `doc.metadata` this early, so this is a
    // no-op for them), which would otherwise discard the OCR pipeline's `psm`/`language`/
    // `tesseract_dict_invalid_word_ratio` keys set on `state.routing.internal_doc.metadata.additional`
    // (`extract_with_ocr_for_page`) before they ever reached a caller. Taken here and
    // merged back in after that literal is built. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let backend_metadata = std::mem::take(&mut doc.metadata.additional);
    if let Some(annotation_text_fallback) = state.annotation_text_fallback.as_ref() {
        extraction::append_annotation_fallback_elements(annotation_text_fallback, &mut doc);
        // Every element of the selected document is tagged, so this reaches the appended ones only. ~keep
        doc.tag_untagged_sources(ElementSource::Native);
    }
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    tracing::debug!(?document_origin, document_is_structured, "selected PDF document origin");

    SelectedDocument {
        doc,
        is_structured: document_is_structured,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        origin: document_origin,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        backend_metadata,
    }
}

fn finalize_metadata(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    warnings: native_finalize::DocumentWarningSources<'_>,
    mut metadata: native_finalize::DocumentMetadataInputs,
    #[cfg(feature = "layout-detection")] markdown_layout_gate_decisions: Option<
        &[crate::pdf::layout_gate::PageGateDecision],
    >,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] ocr_layout_gate_audit: super::OcrLayoutGateDecisions,
) {
    native_finalize::merge_document_warnings(doc, config, warnings);
    native_finalize::record_layout_gate_audit(
        &mut metadata.pdf_metadata,
        #[cfg(feature = "layout-detection")]
        markdown_layout_gate_decisions,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        ocr_layout_gate_audit,
    );
    native_finalize::apply_document_metadata(doc, config, metadata);
}

#[allow(clippy::too_many_arguments)]
fn attach_unrepresented_content(
    selected: &mut SelectedDocument,
    tables: Vec<crate::types::Table>,
    form_fields: Vec<crate::types::PdfFormField>,
    hidden_form_fields: &std::collections::HashSet<usize>,
    config: &ExtractionConfig,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] ocr_tables: &OcrTables,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] routing: &OcrRoutingState,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] rejected_text_layer_pages: &ahash::AHashSet<u32>,
) {
    let SelectedDocument { doc, is_structured, .. } = selected;
    let document_is_structured = *is_structured;
    // Issue #64: surface filled field values in rendered content for
    // output shapes (Markdown/HTML/Djot) that the plain-text widget
    // splice in `native::text` never touches.
    inject_unrepresented_form_field_elements(doc, &form_fields, hidden_form_fields);
    doc.form_fields = form_fields;

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let allow_table_injection = (!document_is_structured
        && (config.output_format != crate::core::config::OutputFormat::Plain
            || selected.origin == PdfDocumentOrigin::Ocr))
        || (selected.origin == PdfDocumentOrigin::Ocr && doc.tables.is_empty());
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let allow_table_injection =
        document_is_structured || config.output_format != crate::core::config::OutputFormat::Plain;
    // The read of an added page brings only its own tables into the flat text. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if routing.structure_omits_native_text {
        attach_tables_of_unread_pages(doc, tables);
    } else {
        attach_unrepresented_tables(doc, tables);
    }
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    attach_unrepresented_tables(doc, tables);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let table_source = |table: &crate::types::Table| ocr_tables.source_of(table.page_number);
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let table_source = |_: &crate::types::Table| ElementSource::Native;
    // Before the injection, which appends at the end and leaves the read's lines of the table in place. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let rejected = |page: u32| rejected_text_layer_pages.contains(&page);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let handles_rejected = match selected.origin {
        PdfDocumentOrigin::Mixed => routing.results_map.is_some(),
        PdfDocumentOrigin::Ocr => !ocr_tables.every_table,
        PdfDocumentOrigin::Native => false,
    };
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let mut withheld = match selected.origin {
        PdfDocumentOrigin::Mixed => match routing.results_map.as_ref() {
            Some(read_pages) => super::read_page_tables::print_tables_of_read_pages(
                doc,
                &|page| read_pages.get(&page).is_some_and(|text| !text.trim().is_empty()),
                &rejected,
            ),
            None => ahash::AHashSet::new(),
        },
        PdfDocumentOrigin::Ocr if !ocr_tables.every_table => {
            super::read_page_tables::print_tables_of_read_pages(doc, &|page| page > 0, &rejected)
        }
        PdfDocumentOrigin::Ocr | PdfDocumentOrigin::Native => ahash::AHashSet::new(),
    };
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if !handles_rejected {
        let read_page = |page: u32| match selected.origin {
            PdfDocumentOrigin::Mixed => routing
                .results_map
                .as_ref()
                .is_some_and(|read| read.get(&page).is_some_and(|text| !text.trim().is_empty())),
            PdfDocumentOrigin::Ocr => true,
            PdfDocumentOrigin::Native => false,
        };
        withheld.extend(
            doc.tables
                .iter()
                .enumerate()
                .filter(|(_, table)| {
                    read_page(table.page_number)
                        && rejected_text_layer_pages.contains(&table.page_number)
                        && table_source(table) == ElementSource::Native
                })
                .map(|(index, _)| index as u32),
        );
    }
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let withheld = ahash::AHashSet::new();
    inject_unrepresented_table_elements(doc, allow_table_injection, &withheld, table_source);
}

/// Attaches images, page rasters, annotations, links, embedded files, pages, OCR elements, formulas
/// and model usage.
async fn attach_assets(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    assets: DocumentAssets<'_>,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] routing: &mut OcrRoutingState,
) {
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let used_ocr = assets.extraction_method.used_ocr();

    if let Some(imgs) = assets.images {
        native_finalize::inject_native_image_elements(
            doc,
            imgs,
            config,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            assets.extraction_method,
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            routing.results_map.as_ref(),
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            assets.read_beside_pictures,
        );
    }

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    native_finalize::append_ocr_page_rasters(
        doc,
        routing.page_rasters.take(),
        config,
        used_ocr,
        assets.extraction_method,
    );

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    native_finalize::inject_ocr_image_placeholders(doc, config, used_ocr);

    doc.annotations = assets.annotations;

    native_finalize::push_link_annotation_uris(doc);

    #[cfg(feature = "pdf")]
    {
        for uri in assets.bookmark_uris {
            doc.push_uri(uri);
        }
        doc.revisions = assets.revisions;
    }

    #[cfg(all(feature = "pdf", feature = "tokio-runtime"))]
    native_finalize::attach_embedded_files(doc, assets.attachments, config).await;

    // The added placed text goes in last, so that no step before reads it. A page whose text is an
    // OCR read takes none: the map and the list name every such page. A page whose blank OCR read gave way to the
    // native text takes it, and so does a page read without its native glyphs. ~keep
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    let read_by_ocr = |page: u32| {
        #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
        if assets.textless.contains(&page) {
            return false;
        }
        routing.results_map.as_ref().is_some_and(|map| map.contains_key(&page)) || assets.ocr_text_pages.contains(&page)
    };
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let read_by_ocr = |_: u32| false;
    let mut final_pages = assets.final_pages;
    crate::pdf::native::placed_additions::append(doc, final_pages.as_mut(), &assets.placed_text, read_by_ocr);

    native_finalize::attach_prebuilt_pages(
        doc,
        config,
        final_pages,
        assets.coordinate_frames,
        assets.extraction_method,
        #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
        assets.ocr_text_pages,
    );

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if !routing.elements.is_empty() {
        doc.prebuilt_ocr_elements = Some(std::mem::take(&mut routing.elements));
    }

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if !routing.formulas.is_empty() {
        doc.formulas = std::mem::take(&mut routing.formulas);
    }

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if !routing.llm_usage.is_empty() {
        doc.llm_usage
            .get_or_insert_with(Vec::new)
            .extend(std::mem::take(&mut routing.llm_usage));
    }
}

fn record_truncated_pages(doc: &mut InternalDocument, truncated_pages: Option<TruncatedPages>) {
    if let Some(TruncatedPages { limit, total }) = truncated_pages {
        doc.set_source_page_count(total as u32);
        doc.processing_warnings.push(prefix_warning(limit, total));
        if let Some(pages) = doc.metadata.pages.as_mut() {
            pages.total_count = total as u32;
        }
        if let Some(crate::types::FormatMetadata::Pdf(pdf)) = doc.metadata.format.as_mut() {
            pdf.page_count = Some(total as u32);
        }
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ocr_tables(state: &PageContentState, config: &ExtractionConfig) -> OcrTables {
    OcrTables {
        every_table: state.tables_from_ocr,
        pages: state
            .routing
            .structured_pages
            .iter()
            .flat_map(|pages| pages.keys().copied())
            .collect(),
        source: ocr_element_source(state.extraction_method, config),
    }
}

/// The source of what the OCR route or a mixed document's OCR pages read. A mixed document's pages
/// count as OCR whichever backend read them.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ocr_element_source(extraction_method: ExtractionMethod, config: &ExtractionConfig) -> ElementSource {
    let vlm_backend = config
        .ocr
        .as_ref()
        .is_some_and(|ocr| crate::plugins::registry::backend_is(&ocr.backend, crate::plugins::registry::VLM));
    if extraction_method == ExtractionMethod::Ocr && vlm_backend {
        ElementSource::Vlm
    } else {
        ElementSource::Ocr
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[allow(clippy::too_many_arguments)]
pub(super) fn select_pdf_document(
    extraction_method: ExtractionMethod,
    text: &str,
    mime_type: &str,
    pre_rendered_doc: Option<InternalDocument>,
    ocr_internal_doc: Option<InternalDocument>,
    ocr_results: Option<&ahash::AHashMap<u32, String>>,
    structured_ocr_pages: Option<&ahash::AHashMap<u32, InternalDocument>>,
    boundaries: Option<&[crate::types::PageBoundary]>,
    output_format: &crate::core::config::OutputFormat,
) -> (InternalDocument, PdfDocumentOrigin, bool) {
    let (mut doc, origin, structured) = match extraction_method {
        ExtractionMethod::Native => {
            let (mut document, structured) = select_native_pdf_document(text, mime_type, pre_rendered_doc, boundaries);
            document.tag_untagged_sources(ElementSource::Native);
            (document, PdfDocumentOrigin::Native, structured)
        }
        ExtractionMethod::Mixed => {
            // A native document with no text layer at all (a fully scanned PDF) makes
            // `pre_rendered_doc` `None`: `extract_document_structure_from_segments` ran
            // over zero segments and its caller (`extraction.rs`) collapses an empty
            // result to `None` rather than an empty `InternalDocument`. That used to fall
            // straight through to `flat_pdf_document`, which only ever emits `Paragraph`
            // elements from `text` -- discarding every heading/list-item the document-global
            // OCR heuristic (`ocr::heuristically_restructured_ocr_pages`) recovered into
            // `structured_ocr_pages`, because nothing here ever looked at that map. `text`
            // has already had the OCR replacements applied (see `apply_ocr_page_replacements`
            // upstream) so `flat_pdf_document` still seeds the right per-page paragraphs for
            // every page, OCR'd or not; the merge below then replaces the OCR'd pages'
            // flattened paragraphs with their structured elements, exactly like the
            // `Some(pre_rendered_doc)` branch already does for a native document.
            //
            // Gated on `output_format != Plain`: `render_plain` renders straight off
            // `doc.elements`, so merging in `structured_ocr_pages` (paragraph-segmented
            // per-page OCR documents, not the raw line-broken text `flat_pdf_document`
            // splits on) would change Plain-format bytes for a document that previously
            // never took this branch's merge path. Plain output for this `None` case
            // must stay exactly what `flat_pdf_document(text, ..)` alone produced before
            // this fix.
            let had_native_document = pre_rendered_doc.is_some();
            let mut doc = pre_rendered_doc.unwrap_or_else(|| {
                let mut flat = flat_pdf_document(text, mime_type, boundaries);
                // The flat text already holds the reads of the replaced pages; a paragraph with no
                // page may hold any of them. ~keep
                let replaced = |page: &u32| {
                    ocr_results.is_some_and(|results| results.get(page).is_some_and(|read| !read.trim().is_empty()))
                };
                let any_replaced = ocr_results.is_some_and(|results| results.keys().any(replaced));
                for element in &mut flat.elements {
                    element.source = Some(if element.page.as_ref().map_or(any_replaced, replaced) {
                        ElementSource::Ocr
                    } else {
                        ElementSource::Native
                    });
                }
                flat
            });
            doc.tag_untagged_sources(ElementSource::Native);
            let should_merge = had_native_document || *output_format != crate::core::config::OutputFormat::Plain;
            let merged_ocr_content = if should_merge && let Some(results) = ocr_results {
                if let Some(structured_pages) = structured_ocr_pages {
                    merge_structured_pages_replacing_tables(&mut doc, results, structured_pages);
                } else {
                    ocr::merge_ocr_pages_into_internal_document(&mut doc, results);
                }
                true
            } else {
                false
            };
            doc.tag_untagged_sources(ElementSource::Ocr);
            (doc, PdfDocumentOrigin::Mixed, had_native_document || merged_ocr_content)
        }
        ExtractionMethod::Ocr => {
            let structured = ocr_internal_doc.is_some();
            let mut document = ocr_internal_doc.unwrap_or_else(|| flat_pdf_document(text, mime_type, boundaries));
            document.tag_untagged_sources(ElementSource::Ocr);
            (document, PdfDocumentOrigin::Ocr, structured)
        }
    };
    if extraction_method == ExtractionMethod::Mixed
        && let (Some(replacements), Some(pages)) = (ocr_results, structured_ocr_pages)
    {
        // Plain output can skip structural merging but still owns the accepted pages' diagnostics. ~keep
        ocr::merge_source_strip_frames(&mut doc, replacements, pages);
        ocr::merge_page_segmentation_modes(&mut doc, replacements, pages);
    }
    doc.mime_type = mime_type.to_string();
    (doc, origin, structured)
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod element_source_tests;

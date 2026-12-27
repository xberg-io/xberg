//! Stages that finish the `InternalDocument` built by `PdfExtractor::extract_core_native_with_layout_pages`.

#[cfg_attr(
    all(feature = "layout-detection", not(any(feature = "ocr", feature = "ocr-pipeline"))),
    allow(unused_imports)
)]
use super::OcrLayoutGateDecisions;
use super::apply_extracted_pdf_metadata;
use super::extraction;
#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
use super::insert_image_ocr_text_anchor;
#[cfg(feature = "layout-detection")]
use super::layout_gate_metadata;
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
use super::region_vlm;
use super::unmapped_glyphs;
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
use super::{FormulaContext, recognize_pdf_formula_page_inputs, select_formula_page_inputs};
use super::{assign_hierarchy_to_pages, reconcile_native_page_tables};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use super::{attach_ocr_text_page_marks, clear_blank_flag_of_unread_pages};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use super::{replace_page_content_with_ocr_text, replace_pages_with_ocr_page_texts};
use crate::core::config::ExtractionConfig;
use crate::types::ExtractionMethod;
use crate::types::PdfPageCoordinateFrame;
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
use crate::types::metadata_keys;
use crate::types::{ExtractedImage, Metadata, PageContent};

pub(super) fn push_link_annotation_uris(doc: &mut InternalDocument) {
    use crate::types::annotations::PdfAnnotationType;
    use crate::types::uri::{ExtractedUri, UriKind};

    let uris: Vec<ExtractedUri> = doc
        .annotations
        .as_ref()
        .map(|annotations| {
            annotations
                .iter()
                .filter(|a| a.annotation_type == PdfAnnotationType::Link)
                .filter_map(|a| {
                    a.content.as_ref().map(|url| {
                        let kind = if url.starts_with('#') {
                            UriKind::Anchor
                        } else if url.starts_with("mailto:") {
                            UriKind::Email
                        } else {
                            UriKind::Hyperlink
                        };
                        ExtractedUri {
                            url: url.clone(),
                            label: Some(url.clone()),
                            page: Some(a.page_number),
                            kind,
                        }
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    for uri in uris {
        doc.push_uri(uri);
    }
}

// GH#1653 + GH#1654: one raw-MediaBox coordinate frame per PDF page with a usable
// MediaBox and a valid/absent `/Rotate`. One shared record covers both issues: a consumer
// needs the MediaBox origin (which can be non-zero and negative) and the page rotation
// together to place the page's raw-space geometry (hierarchy boxes, table boxes and vector
// geometry). Carried typed on the document; the legacy `metadata.additional` key is
// dual-written by derivation. ~keep
fn attach_page_coordinate_frames(doc: &mut InternalDocument, pdf_page_coordinate_frames: Vec<PdfPageCoordinateFrame>) {
    if !pdf_page_coordinate_frames.is_empty() {
        let frames = serde_json::json!(&pdf_page_coordinate_frames);
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(crate::types::coordinate_frame::PDF_PAGE_COORDINATE_FRAMES_METADATA_KEY),
            frames,
        );
    }
    doc.pdf_page_coordinate_frames = pdf_page_coordinate_frames;
}

pub(super) fn inject_native_image_elements(
    doc: &mut InternalDocument,
    imgs: Vec<ExtractedImage>,
    config: &ExtractionConfig,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))] extraction_method: ExtractionMethod,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))] ocr_results_map: Option<&ahash::AHashMap<u32, String>>,
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))] read_beside_pictures: &[u32],
) {
    // The OCR path injects its own placeholders in `inject_ocr_image_placeholders`
    // (gated on `ocr`/`ocr-pipeline`). ~keep
    let image_anchor = extraction::image_anchor(config);
    let document_has_image_elements = doc.elements.iter().any(|element| {
        #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
        if element.image_ocr_text_anchor_index().is_some() {
            return true;
        }
        matches!(element.kind, ElementKind::Image { .. })
    });
    // A picture element of another page, or of a region that the read of the page found, does not stand
    // for a picture of a page of `read_beside_pictures`. ~keep
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let is_read_beside =
        |img: &ExtractedImage| img.page_number.is_some_and(|page| read_beside_pictures.contains(&page));
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    let is_read_beside = |_: &ExtractedImage| false;
    if image_anchor != extraction::ImageAnchor::None {
        for (idx, img) in imgs.iter().enumerate() {
            if document_has_image_elements && !is_read_beside(img) {
                continue;
            }
            // Page OCR already read the picture as part of the page, so the picture's
            // own OCR text is not rendered there: no anchor, and a placeholder without
            // the text. The OCR merge of a structured document does the same for the
            // pages it replaces. ~keep
            // On a page of `read_beside_pictures` the picture keeps its own read, and the words that
            // the page read holds at their place leave it (`layer_words`). ~keep
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            let page_text_is_from_ocr = extraction_method == ExtractionMethod::Ocr
                || img.page_number.is_some_and(|page| {
                    ocr_results_map.is_some_and(|results| results.contains_key(&page))
                        && !read_beside_pictures.contains(&page)
                });
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            if image_anchor == extraction::ImageAnchor::OcrTextOnly {
                if !page_text_is_from_ocr {
                    insert_image_ocr_text_anchor(
                        doc,
                        InternalElement::image_ocr_text_anchor(idx as u32, img.page_number),
                    );
                }
                continue;
            }
            let kind = ElementKind::Image {
                image_index: idx as u32,
            };
            // The merge of the read kept the placeholder of the picture and hid its text. ~keep
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            if is_read_beside(img)
                && let Some(own) = doc
                    .elements
                    .iter_mut()
                    .find(|element| element.kind == kind && element.page == img.page_number)
            {
                own.restore_image_ocr_rendering();
                continue;
            }
            let mut elem = InternalElement::text(kind, "", 0);
            elem.page = img.page_number;
            #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
            if page_text_is_from_ocr {
                elem.suppress_image_ocr_rendering();
            }
            doc.push_element(elem);
        }
    }
    doc.images = imgs;
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn append_ocr_page_rasters(
    doc: &mut InternalDocument,
    ocr_page_rasters: Option<Vec<ExtractedImage>>,
    config: &ExtractionConfig,
    used_ocr: bool,
    extraction_method: ExtractionMethod,
) {
    let ocr_rasters_bypass = ocr_page_rasters.is_none();
    if let Some(rasters) = ocr_page_rasters {
        let base_idx = doc.images.len() as u32;
        for (offset, mut raster) in rasters.into_iter().enumerate() {
            raster.image_index = base_idx + offset as u32;
            doc.images.push(raster);
        }
    }

    if used_ocr
        && ocr_rasters_bypass
        && extraction_method == ExtractionMethod::Ocr
        && config.images.as_ref().is_some_and(|c| c.include_page_rasters)
    {
        doc.processing_warnings.push(crate::types::ProcessingWarning {
            source: std::borrow::Cow::Borrowed("page_rasters"),
            message: std::borrow::Cow::Borrowed(
                "include_page_rasters is set but no page rasters were produced; \
                 the active OCR backend used document-level processing without per-page rendering",
            ),
        });
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn inject_ocr_image_placeholders(doc: &mut InternalDocument, config: &ExtractionConfig, used_ocr: bool) {
    if used_ocr && !doc.images.is_empty() {
        let images_enabled = config.images.as_ref().map(|c| c.extract_images).unwrap_or(false)
            || config.pdf_options.as_ref().map(|p| p.extract_images).unwrap_or(false);
        if images_enabled && config.images.as_ref().map(|c| c.inject_placeholders).unwrap_or(false) {
            let referenced_images: std::collections::HashSet<u32> = doc
                .elements
                .iter()
                .filter_map(|element| match element.kind {
                    ElementKind::Image { image_index } => Some(image_index),
                    _ => None,
                })
                .collect();
            let elems: Vec<InternalElement> = doc
                .images
                .iter()
                .filter(|image| !referenced_images.contains(&image.image_index))
                .map(|img| {
                    let elem = InternalElement::text(
                        ElementKind::Image {
                            image_index: img.image_index,
                        },
                        "",
                        0,
                    );
                    if let Some(page) = img.page_number {
                        elem.with_page(page)
                    } else {
                        elem
                    }
                })
                .collect();
            for elem in elems {
                doc.push_element(elem);
            }
        }
    }
}

// Record the layout gate's audit trail, read here from whichever pass ran it
// (`OcrRoutingState::layout_gate_audit`, or the markdown gate). Compiled whenever `pdf` is on so
// `ocr_layout_gate_audit` keeps a reader in profiles without layout-detection (it is always
// `(None, None)` there and the fields stay `None`). ~keep
pub(super) fn record_layout_gate_audit(
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
    #[cfg(feature = "layout-detection")] markdown_layout_gate_decisions: Option<
        &[crate::pdf::layout_gate::PageGateDecision],
    >,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] ocr_layout_gate_audit: OcrLayoutGateDecisions,
) {
    #[cfg(feature = "layout-detection")]
    #[allow(unused_mut)]
    let (mut gated_pages, mut gate_reasons) = layout_gate_metadata(markdown_layout_gate_decisions);
    #[cfg(not(feature = "layout-detection"))]
    #[allow(unused_mut)]
    let (mut gated_pages, mut gate_reasons): OcrLayoutGateDecisions = (None, None);
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    if gated_pages.is_none() {
        let (ocr_gated_pages, ocr_gate_reasons) = ocr_layout_gate_audit;
        gated_pages = ocr_gated_pages;
        gate_reasons = ocr_gate_reasons;
    }
    pdf_metadata.pdf_specific.layout_gated_pages = gated_pages;
    pdf_metadata.pdf_specific.layout_gate_reasons = gate_reasons;
}

pub(super) struct DocumentWarningSources<'a> {
    pub(super) lost_glyphs: usize,
    pub(super) pdf_extraction_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub(super) ocr_fallback_warnings: &'a mut Vec<crate::types::ProcessingWarning>,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub(super) ocr_page_failures: &'a mut Vec<crate::types::OcrPageFailure>,
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    pub(super) markdown_layout_warning: Option<crate::types::ProcessingWarning>,
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    pub(super) markdown_layout_glyph_drop_warnings: Vec<crate::types::ProcessingWarning>,
}

pub(super) fn merge_document_warnings(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    sources: DocumentWarningSources<'_>,
) {
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    crate::core::diagnostics::dedup_extend_warnings(
        &mut doc.processing_warnings,
        std::mem::take(sources.ocr_fallback_warnings),
    );
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    doc.ocr_page_failures.append(sources.ocr_page_failures);
    if let Some(warning) = unmapped_glyphs::lost_glyph_warning(sources.lost_glyphs, config) {
        crate::core::diagnostics::push_warning_deduped(&mut doc.processing_warnings, warning);
    }

    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    crate::core::diagnostics::dedup_extend_warnings(
        &mut doc.processing_warnings,
        std::mem::take(sources.pdf_extraction_warnings),
    );
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    doc.processing_warnings.append(sources.pdf_extraction_warnings);

    drain_render_warnings(doc, config);

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    push_layout_warnings(
        doc,
        sources.markdown_layout_warning,
        sources.markdown_layout_glyph_drop_warnings,
    );
}

pub(super) struct DocumentMetadataInputs {
    pub(super) pdf_metadata: crate::pdf::metadata::PdfExtractionMetadata,
    pub(super) output_format: Option<String>,
    pub(super) image_preprocessing: Option<crate::types::ImagePreprocessingMetadata>,
    pub(super) used_ocr: bool,
    pub(super) extraction_method: ExtractionMethod,
    pub(super) pdf_page_labels: Option<Vec<String>>,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub(super) ocr_backend_additional_metadata: ahash::AHashMap<std::borrow::Cow<'static, str>, serde_json::Value>,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    pub(super) ocr_coordinate_frames: Vec<crate::types::OcrPageCoordinateFrame>,
}

pub(super) fn apply_document_metadata(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    inputs: DocumentMetadataInputs,
) {
    let extract_pdf_metadata = config
        .pdf_options
        .as_ref()
        .is_none_or(|options| options.extract_metadata);
    doc.metadata = Metadata {
        output_format: inputs.output_format,
        image_preprocessing: inputs.image_preprocessing,
        ocr_used: inputs.used_ocr,
        ..Default::default()
    };
    apply_extracted_pdf_metadata(&mut doc.metadata, inputs.pdf_metadata, extract_pdf_metadata);
    doc.metadata.additional.insert(
        std::borrow::Cow::Borrowed(metadata_keys::EXTRACTION_METHOD),
        serde_json::Value::String(inputs.extraction_method.as_str().to_string()),
    );
    // #1575: restore the OCR-pipeline keys taken above, now that the fresh `Metadata`
    // literal they would otherwise have been lost to already exists.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    doc.metadata.additional.extend(inputs.ocr_backend_additional_metadata);

    // GH#1645: one authoritative processed-raster coordinate frame per OCR page with
    // public elements, so a multi-page consumer can normalize `OcrElement` geometry
    // without relying on the single document-wide `ocr_processed_image_width/height`
    // pair, which cannot describe differently sized, preprocessed, or rotated pages.
    // Carried typed on the result and dual-written to `additional` through 2.0.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    {
        doc.ocr_page_coordinate_frames = inputs.ocr_coordinate_frames;
        if !doc.ocr_page_coordinate_frames.is_empty() {
            let frames = serde_json::json!(&doc.ocr_page_coordinate_frames);
            doc.metadata.additional.insert(
                std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_PAGE_COORDINATE_FRAMES_METADATA_KEY),
                frames,
            );
        }
    }

    // Issue #66: `/PageLabels` — one display label per page, index-aligned
    // with `pdf_metadata.page_structure`/`PageBoundary::page_number`.
    // `PdfMetadata` is an alef-listed type (no new public fields), so this
    // rides in `additional` instead. ~keep
    if extract_pdf_metadata && let Some(labels) = inputs.pdf_page_labels {
        doc.metadata.additional.insert(
            std::borrow::Cow::Borrowed(metadata_keys::PAGE_LABELS),
            serde_json::json!(labels),
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) struct OcrPageSources<'a> {
    pub(super) page_texts: Option<&'a [String]>,
    pub(super) document_page_texts: Option<&'a [String]>,
    pub(super) results_map: Option<&'a ahash::AHashMap<u32, String>>,
}

/// Returns the pages whose content came from an accepted OCR read.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn apply_ocr_to_page_contents(
    config: &ExtractionConfig,
    sources: OcrPageSources<'_>,
    page_contents: &mut Option<Vec<PageContent>>,
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
) -> Vec<u32> {
    let mut ocr_text_pages: Vec<u32> = Vec::new();
    let keep_native_content = config.pages.as_ref().is_some_and(|pages| pages.keep_native_content);

    if let Some(pts) = sources.page_texts {
        if let Some(pages) = page_contents.as_mut() {
            ocr_text_pages.extend(replace_pages_with_ocr_page_texts(
                pages,
                pts,
                sources.document_page_texts,
                keep_native_content,
            ));
        } else {
            // Only the pages whose read the output kept: an empty per-page text was
            // discarded, not accepted (#2939).
            ocr_text_pages.extend(
                pts.iter()
                    .enumerate()
                    .filter(|(_, text)| !text.trim().is_empty())
                    .map(|(index, _)| (index + 1) as u32),
            );
            // The pages carry the restored native text of a discarded read, like the
            // document does (GH#3013).
            let page_texts = sources.document_page_texts.unwrap_or(pts);
            *page_contents = Some(page_contents_from_texts(page_texts));
        }
    }

    if let Some(results_map) = sources.results_map
        && let Some(pages) = page_contents.as_mut()
    {
        // The map holds only the pages `accepted_ocr_page_replacements` kept -- a
        // blank or discarded read is filtered and warned about there (unit-tested in
        // `ocr::tests`) -- so a page whose read the noise gate dropped is never
        // marked here (#2939).
        for page in pages.iter_mut() {
            if let Some(ocr_text) = results_map.get(&page.page_number) {
                replace_page_content_with_ocr_text(page, ocr_text, keep_native_content);
                ocr_text_pages.push(page.page_number);
            }
        }
    }

    sync_page_structure_blank_flags(page_contents.as_deref(), pdf_metadata);
    ocr_text_pages
}

#[cfg(all(feature = "pdf", feature = "tokio-runtime"))]
pub(super) async fn attach_embedded_files(
    doc: &mut InternalDocument,
    attachments: crate::pdf::embedded_files::AttachmentSources,
    config: &ExtractionConfig,
) {
    let (embedded_children, embedded_warnings) =
        crate::pdf::embedded_files::process_embedded_files(attachments, config).await;
    if !embedded_children.is_empty() {
        match doc.children {
            Some(ref mut existing) => existing.extend(embedded_children),
            None => doc.children = Some(embedded_children),
        }
    }
    for warning in embedded_warnings {
        doc.processing_warnings.push(warning);
    }
}

// Native pages with layout hints carry formula elements holding the
// region's glyph text; a configured model replaces it with LaTeX.
// Accepted mixed OCR pages use their own layout inputs; untouched pages
// retain their Markdown inputs. Each page has one formula owner. Each input batch is read on the provider
// that its own layout run ended on: the Markdown run's override and the mixed run's override are separate. ~keep
#[cfg(all(feature = "formula-recognition", feature = "layout-detection"))]
pub(super) async fn recognize_native_formulas(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    content: &bytes::Bytes,
    markdown_layout_inputs: Option<(&[std::sync::Arc<image::RgbImage>], &[crate::layout::DetectionResult])>,
    mixed_formula_layout_inputs: &mut Option<super::ocr::MixedFormulaLayout>,
    markdown_acceleration_override: Option<crate::core::config::acceleration::AccelerationConfig>,
) -> crate::Result<()> {
    let mixed_inputs = mixed_formula_layout_inputs.take();
    let formula_override = |acceleration| super::layout_runner::formula_acceleration_override(config, acceleration);
    let markdown_config =
        super::config_with_layout_acceleration_override(config, formula_override(markdown_acceleration_override));
    let mixed_config = super::config_with_layout_acceleration_override(
        config,
        formula_override(
            mixed_inputs
                .as_ref()
                .and_then(|mixed| mixed.acceleration_override.clone()),
        ),
    );
    if let (Some(context), Some(markdown_layout), Some(mixed_layout)) = (
        FormulaContext::new(config, content),
        markdown_config.resolved_layout_config(),
        mixed_config.resolved_layout_config(),
    ) {
        let mut side_channel = std::mem::take(&mut doc.formulas);
        let inputs = select_formula_page_inputs(
            markdown_layout_inputs,
            &markdown_layout,
            mixed_inputs
                .as_ref()
                .map(|mixed| (mixed.images.as_slice(), mixed.detections.as_slice())),
            &mixed_layout,
        );
        let mut llm_usage = Vec::new();
        let recognized =
            recognize_pdf_formula_page_inputs(Some(&mut *doc), &mut side_channel, &inputs, &context, &mut llm_usage)
                .await;
        doc.formulas = side_channel;
        record_llm_usage(doc, llm_usage);
        crate::core::diagnostics::dedup_extend_warnings(&mut doc.processing_warnings, recognized?);
    }
    Ok(())
}

/// Appends the usage of VLM requests made after OCR to the document's.
#[cfg(any(
    all(feature = "formula-recognition", feature = "layout-detection"),
    all(feature = "liter-llm", feature = "layout-detection")
))]
fn record_llm_usage(doc: &mut InternalDocument, usage: Vec<crate::types::LlmUsage>) {
    if !usage.is_empty() {
        doc.llm_usage.get_or_insert_with(Vec::new).extend(usage);
    }
}

/// Returns whether region answers were injected, so the caller reconciles the prebuilt pages
/// ([`reconcile_region_answer_pages`]).
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(super) async fn inject_vlm_region_results(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    markdown_layout_images: Option<&[std::sync::Arc<image::RgbImage>]>,
    markdown_layout_hints: Option<&[Vec<crate::pdf::structure::types::LayoutHint>]>,
    markdown_layout_detections: Option<&[crate::layout::DetectionResult]>,
) -> bool {
    if let Some(plan) = region_vlm::region_plan(config)
        && let (Some(layout_images), Some(hints), Some(detections)) = (
            markdown_layout_images,
            markdown_layout_hints,
            markdown_layout_detections,
        )
    {
        let reads = region_vlm::extract_vlm_regions(layout_images, hints, detections, &plan).await;
        record_llm_usage(doc, reads.usage);
        if let Some(warning) = plan
            .budget
            .and_then(|budget| super::ocr::region_refusal_warning(&reads.refused_pages, budget.limit()))
        {
            crate::core::diagnostics::push_warning_deduped(&mut doc.processing_warnings, warning);
        }
        let region_results = reads.results;
        if !region_results.is_empty() {
            tracing::debug!(
                target: "xberg::extractors::pdf",
                count = region_results.len(),
                "injecting VLM region results into document"
            );
            region_vlm::inject_region_results(doc, region_results, config.security_limits.as_ref());
            return true;
        }
    }
    false
}

/// Brings prebuilt `pages[n].tables` back in line with `doc.tables` after region answers replaced native
/// tables: [`attach_prebuilt_pages`] reconciled them before the answers were injected.
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(super) fn reconcile_region_answer_pages(
    doc: &mut InternalDocument,
    extraction_method: ExtractionMethod,
    ocr_text_pages: &[u32],
) {
    if let Some(pages) = doc.prebuilt_pages.as_mut() {
        reconcile_prebuilt_page_tables(pages, &doc.tables, extraction_method, ocr_text_pages);
    }
}

/// Reconciles the tables of the native pages with `tables`: every page of a Native extraction, and the pages of a
/// Mixed one that OCR did not read (`ocr_text_pages`), whose tables keep their own source.
fn reconcile_prebuilt_page_tables(
    pages: &mut [PageContent],
    tables: &[crate::types::Table],
    extraction_method: ExtractionMethod,
    ocr_text_pages: &[u32],
) {
    match extraction_method {
        ExtractionMethod::Native => reconcile_native_page_tables(pages, tables),
        ExtractionMethod::Mixed => {
            let ocr_owned: Vec<(usize, Vec<std::sync::Arc<crate::types::Table>>)> = pages
                .iter_mut()
                .enumerate()
                .filter(|(_, page)| ocr_text_pages.contains(&page.page_number))
                .map(|(index, page)| (index, std::mem::take(&mut page.tables)))
                .collect();
            let native_tables = tables
                .iter()
                .filter(|table| !ocr_text_pages.contains(&table.page_number));
            reconcile_native_page_tables(pages, native_tables);
            for (index, owned) in ocr_owned {
                pages[index].tables = owned;
            }
        }
        _ => {}
    }
}

pub(super) fn account_document_text(doc: &InternalDocument, config: &ExtractionConfig) -> crate::Result<()> {
    let mut budget = crate::extractors::security::SecurityBudget::from_config(config);
    for elem in &doc.elements {
        budget.account_text(elem.text.len())?;
    }
    Ok(())
}

// The routing gates have read the lost-glyph markers. Pages that stay native must not
// show them, so remove them from every native structure before any later step reads it.
// The text itself, which carries byte offsets, follows once its page boundaries are known. ~keep
pub(super) fn strip_native_lost_glyphs(
    page_contents: &mut Option<Vec<PageContent>>,
    tables: &mut [crate::types::Table],
    pre_rendered_doc: &mut Option<InternalDocument>,
) {
    for page in page_contents.iter_mut().flatten() {
        unmapped_glyphs::strip_page(page);
    }
    for table in tables {
        unmapped_glyphs::strip_table(table);
    }
    if let Some(native_doc) = pre_rendered_doc.as_mut() {
        unmapped_glyphs::strip_document(native_doc);
    }
}

pub(super) fn attach_prebuilt_pages(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
    mut final_pages: Option<Vec<PageContent>>,
    pdf_page_coordinate_frames: Vec<PdfPageCoordinateFrame>,
    extraction_method: ExtractionMethod,
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))] ocr_text_pages: &[u32],
) {
    let hierarchy_disabled = config
        .pdf_options
        .as_ref()
        .and_then(|options| options.hierarchy.as_ref())
        .is_some_and(|hierarchy| !hierarchy.enabled);
    if let Some(ref mut pages) = final_pages
        && !hierarchy_disabled
    {
        assign_hierarchy_to_pages(pages, doc);
    }

    attach_page_coordinate_frames(doc, pdf_page_coordinate_frames);

    // Native snapshots were captured before canonical filtering, ordering and IDs.
    // Reconcile only tables here, and only of native pages; OCR and custom extractor page ownership is separate.
    #[cfg(not(any(feature = "ocr", feature = "ocr-pipeline")))]
    let ocr_text_pages: &[u32] = &[];
    if let Some(ref mut pages) = final_pages {
        reconcile_prebuilt_page_tables(pages, &doc.tables, extraction_method, ocr_text_pages);
    }
    // Last: the stages above recompute the flag from each page's text, and the OCR document
    // carries the unread pages in its own failure list.
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    clear_blank_flag_of_unread_pages(&mut final_pages, &mut doc.metadata.pages, &doc.ocr_page_failures);
    doc.prebuilt_pages = final_pages;
    #[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
    attach_ocr_text_page_marks(doc, ocr_text_pages.to_vec());
}

/// Add what the page renders of this document reported. The layout pass returns its warnings with
/// its result instead, and [`push_layout_warnings`] adds those of the Markdown path.
fn drain_render_warnings(doc: &mut InternalDocument, config: &ExtractionConfig) {
    let Some(sink) = &config.runtime.render_warnings else {
        return;
    };
    for warning in sink.take() {
        crate::core::diagnostics::push_warning_deduped(&mut doc.processing_warnings, warning);
    }
}

#[cfg(all(feature = "pdf", feature = "layout-detection"))]
fn push_layout_warnings(
    doc: &mut InternalDocument,
    markdown_layout_warning: Option<crate::types::ProcessingWarning>,
    markdown_layout_glyph_drop_warnings: Vec<crate::types::ProcessingWarning>,
) {
    // Surface a hard layout-inference failure (e.g. CoreML kernel error) so
    // degraded no-layout output is never silent to the caller (#1344). Runs
    // whenever layout-detection is on, independent of OCR.
    if let Some(warning) = markdown_layout_warning {
        crate::core::diagnostics::push_warning_deduped(&mut doc.processing_warnings, warning);
    }

    for warning in markdown_layout_glyph_drop_warnings {
        crate::core::diagnostics::push_warning_deduped(&mut doc.processing_warnings, warning);
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
pub(super) fn page_contents_from_texts(page_texts: &[String]) -> Vec<PageContent> {
    page_texts
        .iter()
        .enumerate()
        .map(|(i, text)| {
            let content = crate::pdf::text::fix_pdf_control_chars(text).into_owned();
            let is_blank = Some(crate::extraction::blank_detection::is_page_text_blank(&content));
            crate::types::PageContent {
                page_number: (i + 1) as u32,
                content,
                tables: Vec::new(),
                image_indices: vec![],
                image_preprocessing: None,
                hierarchy: None,
                is_blank,
                layout_regions: Vec::new(),
                speaker_notes: None,
                section_name: None,
                sheet_name: None,
                ocr_confidence: None,
                native_content: None,
                geometry: None,
                viewports: Vec::new(),
            }
        })
        .collect()
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn sync_page_structure_blank_flags(
    page_contents: Option<&[PageContent]>,
    pdf_metadata: &mut crate::pdf::metadata::PdfExtractionMetadata,
) {
    if let Some(content_pages) = page_contents
        && let Some(ref mut page_structure) = pdf_metadata.page_structure
    {
        for info in page_structure.pages.iter_mut() {
            if let Some(content_page) = content_pages.iter().find(|p| p.page_number == info.number) {
                info.is_blank = content_page.is_blank;
            }
        }
    }
}

#[cfg(all(test, any(feature = "ocr", feature = "ocr-pipeline")))]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn table(page_number: u32, id: &str) -> crate::types::Table {
        crate::types::Table {
            cells: vec![vec![id.to_string()]],
            page_number,
            ..Default::default()
        }
    }

    fn page(page_number: u32, tables: Vec<crate::types::Table>) -> PageContent {
        PageContent {
            page_number,
            content: String::new(),
            tables: tables.into_iter().map(Arc::new).collect(),
            image_indices: Vec::new(),
            image_preprocessing: None,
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
        }
    }

    fn listed(pages: &[PageContent]) -> Vec<Vec<String>> {
        pages
            .iter()
            .map(|page| page.tables.iter().map(|table| table.cells[0][0].clone()).collect())
            .collect()
    }

    /// Page 1 is native and lists a table canonical filtering dropped; page 2 was read by OCR.
    fn mixed_pages() -> Vec<PageContent> {
        vec![
            page(1, vec![table(1, "native"), table(1, "filtered")]),
            page(2, vec![table(2, "ocr")]),
        ]
    }

    #[test]
    fn should_reconcile_only_the_native_pages_tables_of_a_mixed_extraction() {
        let mut doc = InternalDocument::new("pdf");
        doc.tables = vec![table(1, "native"), table(2, "ocr-canonical")];

        attach_prebuilt_pages(
            &mut doc,
            &ExtractionConfig::default(),
            Some(mixed_pages()),
            Vec::new(),
            ExtractionMethod::Mixed,
            &[2],
        );

        let pages = doc.prebuilt_pages.as_deref().expect("pages");
        assert_eq!(listed(pages), [vec!["native".to_string()], vec!["ocr".to_string()]]);
    }

    #[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
    #[test]
    fn should_list_a_region_answers_table_on_a_native_page_of_a_mixed_extraction() {
        let mut doc = InternalDocument::new("pdf");
        doc.prebuilt_pages = Some(mixed_pages());
        doc.tables = vec![table(1, "answer"), table(2, "ocr-canonical")];

        reconcile_region_answer_pages(&mut doc, ExtractionMethod::Mixed, &[2]);

        let pages = doc.prebuilt_pages.as_deref().expect("pages");
        assert_eq!(listed(pages), [vec!["answer".to_string()], vec!["ocr".to_string()]]);
    }
}

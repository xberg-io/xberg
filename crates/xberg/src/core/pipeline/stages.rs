//! Pure, stateless pipeline stage functions designed for Temporal activity execution.
//!
//! Each stage takes serializable inputs and produces serializable outputs so
//! Temporal workflows can schedule stages onto appropriately scaled worker queues
//! (`xberg-cpu`, `xberg-ocr`, `xberg-llm`, `xberg-embed`) while persisting heavy
//! intermediate artifacts in S3/MinIO.

use serde::{Deserialize, Serialize};

use crate::core::config::ExtractionConfig;
use crate::core::extractor::{file, helpers, lenient, resolve_validated_mime};
use crate::types::internal::InternalDocument;
use crate::types::{ExtractedDocument, LlmUsage, ProcessingWarning};
use crate::{Result, XbergError};

#[cfg(all(feature = "pdf", feature = "layout-detection", feature = "tokio-runtime"))]
pub use crate::extractors::pdf::temporal_layout::{PdfLayoutRange, scan_range as stage_scan_pdf_layout_range};

/// Use precomputed page-local layout in the standard document assembly path.
#[cfg(all(feature = "pdf", feature = "layout-detection", feature = "tokio-runtime"))]
pub async fn stage_extract_pdf_with_layout_ranges(
    content: &[u8],
    config: &ExtractionConfig,
    ranges: Vec<PdfLayoutRange>,
) -> Result<ExtractStageOutput> {
    crate::extractors::pdf::temporal_layout::with_precomputed_ranges(
        ranges,
        stage_extract_format(content, "application/pdf", config, None),
    )
    .await
}

/// Count pages for the distributed native PDF layout prepass, when applicable.
#[cfg(all(feature = "pdf", feature = "layout-detection", feature = "tokio-runtime"))]
pub fn distributed_pdf_layout_page_count(content: &[u8], config: &ExtractionConfig) -> Result<Option<u32>> {
    crate::extractors::pdf::temporal_layout::distributed_page_count(content, config)
}

/// Run request-scoped redaction in a Temporal worker while preserving the redaction witness.
#[doc(hidden)]
#[cfg(feature = "redaction")]
pub async fn extract_external_redaction_in_activity(
    input: crate::ExtractInput,
    config: &ExtractionConfig,
    findings: Vec<crate::core::config::ExternalRedactionFinding>,
    offset_encoding: crate::core::config::RedactionOffsetEncoding,
    max_findings: Option<u32>,
) -> Result<crate::ExtractionResult> {
    crate::engine::Engine::new_default()
        .extract_external_redaction_in_activity(input, config, findings, offset_encoding, max_findings)
        .await
}

/// Run PDF region extraction in a Temporal worker while retaining native layout evidence.
#[doc(hidden)]
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub async fn extract_layout_region_text_in_activity(
    input: crate::ExtractInput,
    config: &ExtractionConfig,
    pages: Vec<u32>,
) -> Result<crate::engine::LayoutRegionTextExtraction> {
    crate::engine::Engine::new_default()
        .extract_layout_region_text_in_activity(input, config, pages)
        .await
}

use super::execution::{execute_processor_stages, execute_validators};
use super::features::{execute_chunking, execute_language_detection, execute_token_reduction};
use super::initialization::{builtin_registration_error, initialize_processor_cache_for_async_pipeline};
use super::{
    CaptioningCarryOver, append_embedded_image_ocr_text, apply_data_base64_pass, apply_element_transform,
    apply_output_format, config_without_chunk_vectors_after_time_limit, discard_diverged_formatted_content,
    discard_diverged_internal_document, drop_ocr_only_images, format, image_ocr_text_rendering,
    images_without_an_element, normalize_nfc, page_markers, populate_document_counts, processors_without_captioning,
    push_builtin_registration_warning, replace_embedded_image_markdown_with_ocr, run_captioning_prepass,
    should_retain_images_after_ocr,
};

/// Routing hint produced by Stage 1 (`stage_ingest_and_plan`) telling the Temporal
/// workflow which task queues and conditional stages are needed for this document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestPlan {
    /// Validated MIME type (sniffed if caller supplied a generic/empty type).
    pub mime_type: String,
    /// Deterministic BLAKE3 content + normalized config cache key.
    pub cache_key: String,
    /// Hex BLAKE3 digest of the raw input bytes.
    pub content_hash: String,
    /// Raw byte size of the input document.
    pub content_len: usize,
    /// Whether `extract_format` should run on the OCR/ML worker queue rather than CPU.
    pub route_extract_to_ocr_queue: bool,
    /// Whether `structured_llm_extract` (Stage 5) should be scheduled.
    pub needs_structured_llm: bool,
    /// Whether `chunk_embed_finalize` (Stage 6) needs ML embeddings/reranking queue.
    pub route_finalize_to_embed_queue: bool,
    /// Whether this input is an archive container that should unpack & fan out child workflows.
    #[serde(default)]
    pub is_archive_fanout: bool,
    /// Whether this extraction result is eligible for content-addressed S3 caching.
    pub cacheable: bool,
    /// Page count when the native layout prepass can be split across Temporal workers.
    #[serde(default)]
    pub pdf_layout_page_count: Option<u32>,
}

/// Output of Stage 2 (`stage_extract_format`).
#[derive(Debug, Clone)]
pub struct ExtractStageOutput {
    /// Raw extracted [`InternalDocument`] ready for snapshotting/offloading to S3.
    pub document: InternalDocument,
    /// Whether the built-in HTML extractor produced this document.
    pub builtin_html_origin: bool,
    /// Whether Stage 3 (`stage_process_embedded_images`) should run on the OCR queue.
    pub needs_embedded_image_ocr: bool,
    /// Image indices selected for embedded-image OCR (empty when not needed).
    pub embedded_image_positions: Vec<usize>,
}

/// Summary returned by Stage 3 (`stage_process_embedded_images`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbeddedImageOcrSummary {
    /// Number of embedded images sent through OCR.
    pub images_processed: usize,
    /// Number of embedded images that failed OCR (recorded as processing warnings).
    pub images_failed: usize,
}

/// Result of reading one unique embedded raster. Workers apply it to every matching position.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedImageOcrPatch {
    pub result: Option<Box<ExtractedDocument>>,
    pub warnings: Vec<ProcessingWarning>,
    pub repaired_rows: bool,
}

/// Group raster images with identical bytes. Metafiles share a document-wide budget and
/// must run together through the existing embedded-image stage.
pub fn embedded_raster_groups(doc: &InternalDocument, positions: &[usize]) -> Option<Vec<Vec<usize>>> {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    {
        let mut by_content = std::collections::HashMap::new();
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for &index in positions {
            let image = doc.images.get(index)?;
            if image.data.is_empty() || crate::extraction::metafile::kind(&image.data, &image.format).is_some() {
                return None;
            }
            let group = *by_content.entry(blake3::hash(&image.data)).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[group].push(index);
        }
        return Some(groups);
    }
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    {
        let _ = (doc, positions);
        None
    }
}

#[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
fn repair_embedded_rows(source_is_pdf: bool, config: &ExtractionConfig) -> bool {
    source_is_pdf
        && matches!(
            config.output_format,
            crate::core::config::OutputFormat::Markdown
                | crate::core::config::OutputFormat::Plain
                | crate::core::config::OutputFormat::Html
        )
}

/// Process a raster on a worker, using the same backend and row assembly as document OCR.
pub async fn stage_ocr_embedded_raster(
    image: crate::types::ExtractedImage,
    source_is_pdf: bool,
    config: &ExtractionConfig,
) -> Result<EmbeddedImageOcrPatch> {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    {
        crate::extractors::ensure_initialized()?;
        let mut warnings = Vec::new();
        let mut repaired = Vec::new();
        let mut images = crate::extraction::image_ocr::process_images_with_ocr(
            vec![image],
            config,
            &mut warnings,
            repair_embedded_rows(source_is_pdf, config).then_some(&mut repaired),
        )
        .await?;
        let result = images.pop().and_then(|image| image.ocr_result);
        Ok(EmbeddedImageOcrPatch {
            result,
            warnings,
            repaired_rows: !repaired.is_empty(),
        })
    }
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    {
        let _ = (image, source_is_pdf, config);
        Err(XbergError::MissingDependency("worker needs the ocr feature".to_owned()))
    }
}

/// Fold distributed OCR results back into the source document before redaction and rendering.
pub fn stage_merge_embedded_rasters(
    document: &mut InternalDocument,
    patches: Vec<(Vec<usize>, EmbeddedImageOcrPatch)>,
    config: &ExtractionConfig,
) {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let mut repaired = Vec::new();
    for (positions, patch) in patches {
        for position in positions {
            if let Some(image) = document.images.get_mut(position) {
                if patch.result.is_some() || !patch.warnings.is_empty() {
                    image.ocr_result.clone_from(&patch.result);
                }
                for warning in &patch.warnings {
                    let mut warning = warning.clone();
                    if let Some(message) = warning.message.strip_prefix("Image 0 OCR failed: ") {
                        warning.message = format!("Image {position} OCR failed: {message}").into();
                    }
                    document.processing_warnings.push(warning);
                }
                #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
                if patch.repaired_rows {
                    repaired.push(position);
                }
            }
        }
    }
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    if config.output_format != crate::core::config::OutputFormat::Plain && !repaired.is_empty() {
        super::mark_embedded_image_rows(document, &repaired, &(0..repaired.len()).collect::<Vec<_>>());
    }
    let _ = config;
}

/// Output of Stage 4 (`stage_postprocess_redact_render`), captured right before
/// LLM structured extraction (which requires plain text) and final output formatting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostProcessStageOutput {
    /// Redacted, validated, NFC-normalized document (plain text in `content`).
    pub document: ExtractedDocument,
    /// Pre-rendered formatted content (`ExtractedDocument::formatted_content` is
    /// `#[serde(skip)]`, so we carry it explicitly across the Stage 4 → Stage 6 boundary).
    pub formatted_content: Option<String>,
    /// Optional Markdown heading source computed up front for the Markdown chunker (#213).
    pub chunker_heading_source: Option<String>,
    /// Count of OCR-only embedded images dropped after folding their OCR text.
    pub images_dropped_after_ocr: usize,
}

/// Output of Stage 5 (`stage_structured_llm_extract`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StructuredLlmStageOutput {
    /// Structured JSON output produced by `liter-llm`, if any.
    pub structured_output: Option<serde_json::Value>,
    /// LLM token/cost usage records emitted by the call.
    pub llm_usage: Vec<LlmUsage>,
    /// Non-fatal warnings recorded if structured extraction failed gracefully.
    pub warnings: Vec<ProcessingWarning>,
}

/// **Stage 1 (`xberg-cpu`):** Validate config, resolve MIME type, compute the
/// deterministic S3 cache key, and produce a routing plan for Temporal.
pub fn stage_ingest_and_plan(
    content: &[u8],
    declared_mime: Option<&str>,
    config: &ExtractionConfig,
) -> Result<IngestPlan> {
    stage_ingest_and_plan_with_filename(content, declared_mime, None, config)
}

/// Resolve the worker's input using the original filename and MIME policy.
pub fn stage_ingest_and_plan_with_filename(
    content: &[u8],
    declared_mime: Option<&str>,
    filename: Option<&str>,
    config: &ExtractionConfig,
) -> Result<IngestPlan> {
    config.validate()?;

    if config.force_ocr && config.effective_disable_ocr() {
        return Err(XbergError::Validation {
            message: "force_ocr and disable_ocr cannot both be true".to_string(),
            source: None,
        });
    }

    if matches!(
        config.ocr_strategy,
        crate::core::config::OcrStrategy::ScannedPages { .. }
    ) && config.effective_disable_ocr()
    {
        return Err(XbergError::Validation {
            message: "ocr_strategy selects scanned pages for OCR, but disable_ocr is true".to_string(),
            source: None,
        });
    }

    let raw_mime = declared_mime
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("application/octet-stream");
    let mime_type = if filename.is_some() {
        crate::core::mime::detect_or_validate_bytes(content, filename, Some(raw_mime), config.mime_detection_policy)?
    } else {
        resolve_validated_mime(content, raw_mime, config)?
    };

    #[cfg(not(feature = "office"))]
    match mime_type.as_str() {
        crate::core::mime::LEGACY_WORD_MIME_TYPE => {
            return Err(XbergError::UnsupportedFormat(
                "Legacy Word extraction requires the `office` feature".to_string(),
            ));
        }
        crate::core::mime::LEGACY_POWERPOINT_MIME_TYPE => {
            return Err(XbergError::UnsupportedFormat(
                "Legacy PowerPoint extraction requires the `office` feature".to_string(),
            ));
        }
        _ => {}
    }

    let content_hash = blake3::hash(content).to_hex().to_string();
    let config_hash = file::hash_extraction_config(config, &mime_type);
    let mut cache_hasher = blake3::Hasher::new();
    cache_hasher.update(b"xberg-temporal-v2\0");
    cache_hasher.update(content_hash.as_bytes());
    cache_hasher.update(b"\0");
    cache_hasher.update(mime_type.as_bytes());
    cache_hasher.update(b"\0");
    cache_hasher.update(config_hash.as_bytes());
    let cache_key = cache_hasher.finalize().to_hex().to_string();

    let is_media_or_image =
        mime_type.starts_with("image/") || mime_type.starts_with("audio/") || mime_type.starts_with("video/");
    #[cfg(feature = "layout-types")]
    let pdf_has_layout = config.layout.is_some();
    #[cfg(not(feature = "layout-types"))]
    let pdf_has_layout = false;
    let is_heavy_pdf =
        mime_type == "application/pdf" && (config.force_ocr || !config.effective_disable_ocr() || pdf_has_layout);
    let route_extract_to_ocr_queue = is_media_or_image || is_heavy_pdf;

    let needs_structured_llm = config.structured_extraction.is_some();
    let route_finalize_to_embed_queue = config
        .chunking
        .as_ref()
        .is_some_and(|c| c.embedding.is_some() || c.sparse_embedding.is_some() || c.late_interaction.is_some());
    #[cfg(feature = "archives")]
    let is_archive_fanout = crate::extractors::archive::is_archive_mime(&mime_type) && config.max_archive_depth > 0;
    #[cfg(not(feature = "archives"))]
    let is_archive_fanout = false;

    let cacheable = config.use_cache;

    Ok(IngestPlan {
        mime_type,
        cache_key,
        content_hash,
        content_len: content.len(),
        route_extract_to_ocr_queue,
        needs_structured_llm,
        route_finalize_to_embed_queue,
        is_archive_fanout,
        cacheable,
        pdf_layout_page_count: None,
    })
}

/// **Stage 2 (`xberg-cpu` or `xberg-ocr`):** Run the format extractor on raw bytes
/// and return the raw [`InternalDocument`] together with embedded-image OCR routing info.
pub async fn stage_extract_format(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
    layout_pages: Option<Vec<u32>>,
) -> Result<ExtractStageOutput> {
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let layout_config = layout_pages.as_ref().map(|_| {
        let mut config = config.clone();
        config.use_layout_for_markdown = true;
        config.layout.get_or_insert_with(Default::default);
        config.use_cache = false;
        config
    });
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let config = layout_config.as_ref().unwrap_or(config);
    let config_with_tessdata = config.resolved_for_extraction();
    let config = config_with_tessdata.as_deref().unwrap_or(config);
    let config = config.normalized();
    let config = config.as_ref();

    crate::core::config::concurrency::init_thread_pools(config.concurrency.as_ref());
    crate::extractors::ensure_initialized()?;

    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    let selection = layout_pages.map(crate::core::layout_pages::LayoutPageSelection::new);
    #[cfg(not(all(feature = "pdf", feature = "layout-detection")))]
    let selection: Option<crate::core::layout_pages::LayoutPageSelection> = {
        if layout_pages.is_some() {
            return Err(XbergError::validation(
                "explicit layout_pages selection requires the `pdf` and `layout-detection` features".to_string(),
            ));
        }
        None
    };

    if selection.is_some() && mime_type != "application/pdf" {
        return Err(XbergError::validation(
            "explicit layout-page selection accepts PDF input only".to_string(),
        ));
    }

    let (extractor, is_builtin) = helpers::get_extractor_with_layout_pages(mime_type, selection.as_ref())?;

    let extraction = Box::pin(extractor.extract_content(content, mime_type, config)).await;

    let (mut doc, builtin_html_origin) = match extraction {
        Ok(mut doc) => {
            file::ensure_builtin_extraction_method(&mut doc, is_builtin);
            let builtin_html = is_builtin && extractor.name() == "html-extractor";
            (doc, builtin_html)
        }
        Err(err) => match lenient::recovery_reason(&err, mime_type, config) {
            Some(reason) => {
                let doc = lenient::extract_plain_text_internal(content, mime_type, config, &reason).await?;
                (doc, false)
            }
            None => return Err(err),
        },
    };

    (doc.ocr_text_only, doc.append_ocr_text) = image_ocr_text_rendering(config);
    doc.escape_markdown = config.escape_markdown;
    crate::rendering::table_math::follow_markdown_escaping(&mut doc);
    doc.include_watermarks = config
        .content_filter
        .as_ref()
        .is_some_and(|filter| filter.include_watermarks);
    doc.table_anchors = config.table_anchors;
    doc.page_marker_format = config
        .pages
        .as_ref()
        .filter(|p| p.insert_page_markers)
        .map(|p| p.marker_format.clone());

    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let embedded_image_positions = if config.runs_ocr_on_embedded_images() && !doc.images.is_empty() {
        let raw = super::image_ocr_positions(&doc);
        super::image_ocr_positions_with_a_reader(&doc, config, raw)
    } else {
        Vec::new()
    };
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    let embedded_image_positions: Vec<usize> = Vec::new();

    let needs_embedded_image_ocr = !embedded_image_positions.is_empty();

    Ok(ExtractStageOutput {
        document: doc,
        builtin_html_origin,
        needs_embedded_image_ocr,
        embedded_image_positions,
    })
}

/// **Stage 3 (`xberg-ocr`, conditional):** Run OCR on selected embedded images and
/// fold their recognized text back into the [`InternalDocument`].
pub async fn stage_process_embedded_images(
    doc: &mut InternalDocument,
    config: &ExtractionConfig,
) -> Result<EmbeddedImageOcrSummary> {
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    let mut summary = EmbeddedImageOcrSummary::default();
    #[cfg(not(all(feature = "ocr", feature = "tokio-runtime")))]
    let summary = EmbeddedImageOcrSummary::default();

    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    if config.runs_ocr_on_embedded_images() && !doc.images.is_empty() {
        let image_positions = super::image_ocr_positions(doc);
        let image_positions = super::image_ocr_positions_with_a_reader(doc, config, image_positions);
        if !image_positions.is_empty() {
            let images_to_process = image_positions
                .iter()
                .map(|&position| doc.images[position].clone())
                .collect();
            let mut repaired_rows = Vec::new();
            let repair_rows = repair_embedded_rows(doc.source_format == "pdf", config);
            summary.images_processed = image_positions.len();
            match crate::extraction::image_ocr::process_images_with_ocr(
                images_to_process,
                config,
                &mut doc.processing_warnings,
                repair_rows.then_some(&mut repaired_rows),
            )
            .await
            {
                Ok(processed) => {
                    if config.output_format != crate::core::config::OutputFormat::Plain {
                        super::mark_embedded_image_rows(doc, &image_positions, &repaired_rows);
                    }
                    for (position, image) in image_positions.into_iter().zip(processed) {
                        doc.images[position] = image;
                    }
                }
                Err(e) => {
                    summary.images_failed = summary.images_processed;
                    doc.processing_warnings.push(ProcessingWarning {
                        source: std::borrow::Cow::Borrowed("image_ocr"),
                        message: std::borrow::Cow::Owned(format!("Image OCR failed: {e}")),
                    });
                }
            }
        }
    }

    let _ = (doc, config);
    Ok(summary)
}

/// **Stage 4 (`xberg-cpu`):** Atomic post-processing, redaction (with witness sealing),
/// validation, NFC normalization, and element transform.
///
/// Stops right before `liter-llm` structured extraction and final output-format swap
/// so Stage 5 can run LLM calls on plain, redacted text with an independent retry policy.
pub async fn stage_postprocess_redact_render(
    mut doc: InternalDocument,
    builtin_html_origin: bool,
    config: &ExtractionConfig,
) -> Result<PostProcessStageOutput> {
    let without_vectors;
    let config = if let Some((trimmed, dropped)) = config_without_chunk_vectors_after_time_limit(config) {
        crate::core::diagnostics::push_warning(
            &mut doc.processing_warnings,
            "pdf_time_limit",
            format!(
                "Skipped after extraction_timeout_secs was reached: {}; chunk boundaries may differ.",
                dropped.join(", ")
            ),
        );
        without_vectors = trimmed;
        &without_vectors
    } else {
        config
    };

    // Re-apply rendering flags in case caller invoked Stage 4 directly without Stage 2.
    (doc.ocr_text_only, doc.append_ocr_text) = image_ocr_text_rendering(config);
    doc.escape_markdown = config.escape_markdown;
    crate::rendering::table_math::follow_markdown_escaping(&mut doc);
    doc.include_watermarks = config
        .content_filter
        .as_ref()
        .is_some_and(|filter| filter.include_watermarks);
    doc.table_anchors = config.table_anchors;
    doc.page_marker_format = config
        .pages
        .as_ref()
        .filter(|p| p.insert_page_markers)
        .map(|p| p.marker_format.clone());

    let inline_images = images_without_an_element(&doc);
    #[cfg(all(feature = "ocr", feature = "tokio-runtime"))]
    super::fold_embedded_image_ocr_text_with_gap(
        &mut doc,
        #[cfg(all(
            feature = "pdf",
            feature = "ocr",
            feature = "tokio-runtime",
            not(target_arch = "wasm32")
        ))]
        None,
    );

    if let Some(format) = doc.page_marker_format.clone() {
        page_markers::inject_page_marker_elements(&mut doc, &format);
    }

    replace_embedded_image_markdown_with_ocr(&mut doc, &inline_images);
    append_embedded_image_ocr_text(&mut doc, &inline_images);

    #[cfg(feature = "redaction")]
    let replace_html_djot = builtin_html_origin
        && config.output_format == crate::core::config::OutputFormat::Djot
        && crate::extraction::derive::surfaces::has_structured_html_djot_prerender(&doc);
    #[cfg(not(feature = "redaction"))]
    let _ = builtin_html_origin;

    let pp_config = config.postprocessor.as_ref();
    let postprocessing_enabled = pp_config.is_none_or(|processor_config| processor_config.enabled);
    let processor_stages = if postprocessing_enabled {
        let snapshot = initialize_processor_cache_for_async_pipeline().await?;
        push_builtin_registration_warning(&mut doc, builtin_registration_error());
        Some(snapshot)
    } else {
        None
    };

    let include_structure = config.include_document_structure;
    let mut captioning_carry_over = CaptioningCarryOver::default();
    if let Some(snapshot) = &processor_stages {
        captioning_carry_over =
            run_captioning_prepass(&mut doc, config, include_structure, &pp_config, &snapshot.middle).await?;
    }

    #[cfg(feature = "chunking")]
    let chunker_heading_source: Option<String> = {
        let needs_markdown = config.chunking.as_ref().is_some_and(|c| {
            c.chunker_type == crate::core::config::ChunkerType::Markdown
                || c.resolve_preset().chunker_type == crate::core::config::ChunkerType::Markdown
        }) && config.output_format == crate::core::config::OutputFormat::Plain;
        if needs_markdown {
            Some(crate::rendering::render_markdown(&doc))
        } else {
            None
        }
    };
    #[cfg(not(feature = "chunking"))]
    let chunker_heading_source: Option<String> = None;

    #[cfg(feature = "redaction")]
    let capture_redaction = processor_stages
        .as_ref()
        .is_some_and(|snapshot| snapshot.builtin_redaction().is_some())
        && (config.redaction.is_some() || crate::text::redaction::external::external_redaction_is_scoped());

    #[cfg(feature = "redaction")]
    if replace_html_djot && capture_redaction && super::execution::should_processor_run(&pp_config, "redaction") {
        doc.pre_rendered_content = None;
    }

    #[cfg(feature = "html")]
    let styled_html_prerender: Option<(String, Option<String>)> = {
        use crate::plugins::InternalRenderer as _;
        if config.output_format == crate::core::config::OutputFormat::Html {
            config.html_output.as_ref().and_then(|html_cfg| {
                match crate::rendering::StyledHtmlRenderer::new(html_cfg.clone()) {
                    Ok(renderer) => match renderer.render(&doc) {
                        Ok(html) => {
                            #[cfg(feature = "redaction")]
                            let verified_plain = capture_redaction.then(|| renderer.verified_plain(&doc)).flatten();
                            #[cfg(not(feature = "redaction"))]
                            let verified_plain = None;
                            Some((html, verified_plain))
                        }
                        Err(e) => {
                            tracing::warn!("StyledHtmlRenderer render failed, falling back to default HTML: {e}");
                            None
                        }
                    },
                    Err(e) => {
                        tracing::warn!("StyledHtmlRenderer construction failed, falling back to default HTML: {e}");
                        None
                    }
                }
            })
        } else {
            None
        }
    };

    let doc_for_elements = if config.result_format == crate::types::ResultFormat::ElementBased {
        Some(doc.clone())
    } else {
        None
    };

    #[cfg(feature = "redaction")]
    let mut result = crate::extraction::derive::surfaces::derive_with_configured_surfaces(
        doc,
        include_structure,
        config,
        capture_redaction,
    );
    #[cfg(not(feature = "redaction"))]
    let mut result =
        crate::extraction::derive::derive_extraction_result(doc, include_structure, config.output_format.clone());
    result.internal_document = doc_for_elements;
    captioning_carry_over.apply(&mut result);

    let images_dropped_after_ocr = if config.runs_ocr_on_embedded_images() && !should_retain_images_after_ocr(config) {
        drop_ocr_only_images(&mut result)
    } else {
        0
    };

    let internal_document_source_content = result.internal_document.is_some().then(|| result.content.clone());

    #[cfg(feature = "html")]
    if let Some((html, _verified_plain)) = styled_html_prerender {
        #[cfg(feature = "redaction")]
        result.set_styled_html(html, _verified_plain.as_deref());
        #[cfg(not(feature = "redaction"))]
        {
            result.formatted_content = Some(html);
        }
    }

    let formatted_content_source = result
        .formatted_content
        .as_ref()
        .map(|formatted| (result.content.clone(), formatted.clone()));

    #[cfg(feature = "image-encode")]
    if let Some(ref image_cfg) = config.images {
        super::apply_output_format_pass_with_security_limits(&mut result, image_cfg, config.security_limits.as_ref());
    }

    if let Some(ref image_cfg) = config.images {
        apply_data_base64_pass(&mut result, image_cfg);
    }

    if let Some(snapshot) = &processor_stages {
        execute_processor_stages(
            &mut result,
            config,
            &pp_config,
            &[(
                crate::plugins::ProcessingStage::Early,
                std::sync::Arc::clone(&snapshot.early),
            )],
            snapshot.builtin_redaction(),
        )
        .await?;
    }

    execute_language_detection(&mut result, config)?;

    // Provisional chunking before Middle/Late processors (recomputed in Stage 6).
    // Omit vector generation here so embeddings only execute once on the embed queue in Stage 6.
    let provisional_config;
    let chunk_cfg = if config
        .chunking
        .as_ref()
        .is_some_and(|c| c.embedding.is_some() || c.sparse_embedding.is_some() || c.late_interaction.is_some())
    {
        let mut trimmed = config.clone();
        if let Some(chunking) = trimmed.chunking.as_mut() {
            chunking.embedding = None;
            chunking.sparse_embedding = None;
            chunking.late_interaction = None;
        }
        provisional_config = trimmed;
        &provisional_config
    } else {
        config
    };
    execute_chunking(&mut result, chunk_cfg, chunker_heading_source.as_deref())?;

    if let Some(snapshot) = &processor_stages {
        let middle_processors = if config.captioning.is_some() {
            processors_without_captioning(&snapshot.middle)
        } else {
            std::sync::Arc::clone(&snapshot.middle)
        };
        execute_processor_stages(
            &mut result,
            config,
            &pp_config,
            &[
                (crate::plugins::ProcessingStage::Middle, middle_processors),
                (
                    crate::plugins::ProcessingStage::Late,
                    std::sync::Arc::clone(&snapshot.late),
                ),
            ],
            snapshot.builtin_redaction(),
        )
        .await?;
    }
    drop(processor_stages);

    execute_token_reduction(&mut result, config)?;
    execute_validators(&result, config).await?;

    normalize_nfc(&mut result);
    discard_diverged_internal_document(&mut result, internal_document_source_content.as_deref());
    discard_diverged_formatted_content(&mut result, formatted_content_source.as_ref());
    apply_element_transform(&mut result, config);

    #[cfg(feature = "redaction")]
    let (mut document, _output_format) = result.into_output(config.output_format.clone());
    #[cfg(not(feature = "redaction"))]
    let mut document = result;
    let formatted_content = document.formatted_content.take();

    Ok(PostProcessStageOutput {
        document,
        formatted_content,
        chunker_heading_source,
        images_dropped_after_ocr,
    })
}

/// **Stage 5 (`xberg-llm`, conditional):** Run schema-driven `liter-llm` structured
/// extraction on the plain, redacted document text.
pub async fn stage_structured_llm_extract(
    plain_content: &str,
    config: &ExtractionConfig,
) -> Result<StructuredLlmStageOutput> {
    let mut output = StructuredLlmStageOutput::default();

    #[cfg(all(feature = "liter-llm", not(target_arch = "wasm32")))]
    if let Some(ref structured_config) = config.structured_extraction {
        match crate::llm::structured::extract_structured(plain_content, structured_config).await {
            Ok((val, usage)) => {
                output.structured_output = Some(val);
                if let Some(usage) = usage {
                    output.llm_usage.push(usage);
                }
            }
            Err(e) => {
                // Propagate retryable/transient transport errors so Temporal can retry
                // on the `xberg-llm` queue; permanent schema/config failures surface cleanly.
                let msg = e.to_string();
                let is_transient = msg.contains("429")
                    || msg.contains("500")
                    || msg.contains("502")
                    || msg.contains("503")
                    || msg.contains("504")
                    || msg.contains("timeout")
                    || msg.contains("timed out")
                    || msg.contains("connection");
                if is_transient {
                    return Err(XbergError::Other(format!("transient structured LLM failure: {e}")));
                }
                if let Some(usage) = crate::llm::usage::usage_from_error(&e) {
                    output.llm_usage.push(usage);
                }
                tracing::warn!("Structured extraction failed: {e}");
                output.warnings.push(ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("structured_extraction"),
                    message: std::borrow::Cow::Owned(format!("Structured extraction failed: {e}")),
                });
            }
        }
    }

    #[cfg(not(feature = "liter-llm"))]
    {
        let _ = plain_content;
        if config.structured_extraction.is_some() {
            output.warnings.push(ProcessingWarning {
                source: std::borrow::Cow::Borrowed("structured_extraction"),
                message: std::borrow::Cow::Borrowed("Structured extraction requires the 'liter-llm' feature"),
            });
        }
    }

    Ok(output)
}

/// **Stage 6 (`xberg-embed` or `xberg-cpu`):** Merge LLM output, swap formatted output
/// into `content`, execute final chunking + embeddings/reranking, compute confidence
/// scores, and package binary outputs (DOCX/PDF).
pub fn stage_chunk_embed_finalize(
    post: PostProcessStageOutput,
    llm: Option<StructuredLlmStageOutput>,
    config: &ExtractionConfig,
) -> Result<ExtractedDocument> {
    let mut doc = post.document;
    doc.formatted_content = post.formatted_content;

    if let Some(llm) = llm {
        if let Some(structured) = llm.structured_output {
            doc.structured_output = Some(structured);
        }
        if !llm.llm_usage.is_empty() {
            doc.llm_usage.get_or_insert_with(Vec::new).extend(llm.llm_usage);
        }
        doc.processing_warnings.extend(llm.warnings);
    }

    let mut result = apply_output_format(doc, config.output_format.clone());

    execute_chunking(&mut result, config, post.chunker_heading_source.as_deref())?;

    populate_document_counts(&mut result, post.images_dropped_after_ocr);

    #[cfg(feature = "heuristics")]
    {
        use crate::heuristics::confidence::{ConfidenceSignals, ConfidenceWeights, score_confidence};
        let text_coverage = super::measure_text_coverage(&result);
        let schema_compliance = super::structured_extraction_compliance(config, &result);
        let signals = ConfidenceSignals::from_extraction_result(&result, schema_compliance, text_coverage);
        result.extraction_confidence = Some(score_confidence(signals, ConfidenceWeights::default()));
    }

    format::finish_output_format(&mut result, &config.output_format)?;

    Ok(result)
}

/// One scraped page or downloaded document returned by [`stage_fetch_url`].
#[derive(Debug, Clone)]
pub struct FetchedUrlItem {
    /// Raw bytes of the HTML page or downloaded document.
    pub bytes: Vec<u8>,
    /// MIME type reported by the HTTP response or downloader.
    pub mime_type: Option<String>,
    /// Optional filename for downloaded documents.
    pub filename: Option<String>,
    /// Final/source URL this item came from.
    pub source_url: String,
    /// `true` when fetched as a non-HTML downloaded document (PDF, DOCX, etc.).
    pub is_downloaded_document: bool,
    /// HTTP status code if available.
    pub status_code: Option<u16>,
}

/// Output of [`stage_fetch_url`] (used by Temporal `UrlIngestionWorkflow`).
#[derive(Debug, Clone, Default)]
pub struct UrlFetchStageOutput {
    /// Fetched pages and downloaded documents ready to be staged into S3/MinIO.
    pub items: Vec<FetchedUrlItem>,
    /// Final URLs reached after redirects.
    pub crawl_final_urls: Vec<String>,
    /// Total redirect hops followed.
    pub crawl_redirect_count: usize,
    /// Deduplicated normalized URLs visited during crawl.
    pub crawl_unique_normalized_urls: Vec<String>,
    /// Count of HTML pages scraped/crawled.
    pub pages_crawled: usize,
    /// Count of non-HTML documents downloaded.
    pub documents_downloaded: usize,
    /// Non-fatal crawl-level error reported by `crawlberg`, if any.
    pub crawl_error: Option<String>,
}

/// **URL Stage (`xberg-cpu`):** Fetch or crawl an `http(s)://` URL using `crawlberg`,
/// returning raw pages and downloaded documents ready to be staged to S3/MinIO and
/// fanned out as Temporal child [`DocumentExtractionWorkflow`]s.
pub async fn stage_fetch_url(url: &str, config: &ExtractionConfig) -> Result<UrlFetchStageOutput> {
    #[cfg(feature = "url-ingestion")]
    {
        use crate::core::config::UrlExtractionMode;
        use crawlberg::CrawlEngine;

        let crawl_config = config.url.crawl.clone();
        crawl_config
            .validate()
            .map_err(|e| XbergError::validation(format!("invalid crawl configuration: {e}")))?;
        let engine = CrawlEngine::builder()
            .config(crawl_config)
            .build()
            .map_err(|e| XbergError::Other(format!("failed to initialize crawl engine: {e}")))?;

        let mut out = UrlFetchStageOutput::default();

        match config.url.mode {
            UrlExtractionMode::Auto | UrlExtractionMode::Document => {
                let scrape = engine
                    .scrape(url)
                    .await
                    .map_err(|e| XbergError::Other(format!("URL scrape failed for '{url}': {e}")))?;
                let final_url = scrape.final_url.clone();
                let status_code = Some(scrape.status_code);
                out.crawl_final_urls.push(final_url.clone());

                if let Some(doc) = scrape.downloaded_document {
                    out.documents_downloaded = 1;
                    out.items.push(FetchedUrlItem {
                        bytes: doc.content,
                        mime_type: Some(doc.mime_type.into_owned()),
                        filename: doc.filename.map(Into::into),
                        source_url: doc.url,
                        is_downloaded_document: true,
                        status_code,
                    });
                } else {
                    out.pages_crawled = 1;
                    let mime = if scrape.content_type.trim().is_empty() {
                        "text/html".to_string()
                    } else {
                        scrape
                            .content_type
                            .split(';')
                            .next()
                            .unwrap_or("text/html")
                            .trim()
                            .to_string()
                    };
                    out.items.push(FetchedUrlItem {
                        bytes: scrape.html.into_bytes(),
                        mime_type: Some(mime),
                        filename: None,
                        source_url: final_url,
                        is_downloaded_document: false,
                        status_code,
                    });
                }
            }
            UrlExtractionMode::Crawl => {
                let crawl = engine
                    .crawl(url)
                    .await
                    .map_err(|e| XbergError::Other(format!("URL crawl failed for '{url}': {e}")))?;
                out.crawl_final_urls.push(crawl.final_url.clone());
                out.crawl_redirect_count = crawl.redirect_count;
                out.crawl_error = crawl.error.clone();
                out.pages_crawled = crawl.pages.len();

                let mut seen = std::collections::HashSet::new();
                for page in &crawl.pages {
                    if seen.insert(page.normalized_url.as_str()) {
                        out.crawl_unique_normalized_urls.push(page.normalized_url.clone());
                    }
                }

                for page in crawl.pages {
                    let status_code = Some(page.status_code);
                    if let Some(doc) = page.downloaded_document {
                        out.documents_downloaded += 1;
                        out.items.push(FetchedUrlItem {
                            bytes: doc.content,
                            mime_type: Some(doc.mime_type.into_owned()),
                            filename: doc.filename.map(Into::into),
                            source_url: doc.url,
                            is_downloaded_document: true,
                            status_code,
                        });
                    } else {
                        let mime = if page.content_type.trim().is_empty() {
                            "text/html".to_string()
                        } else {
                            page.content_type
                                .split(';')
                                .next()
                                .unwrap_or("text/html")
                                .trim()
                                .to_string()
                        };
                        out.items.push(FetchedUrlItem {
                            bytes: page.html.into_bytes(),
                            mime_type: Some(mime),
                            filename: None,
                            source_url: page.url,
                            is_downloaded_document: false,
                            status_code,
                        });
                    }
                }
            }
        }

        Ok(out)
    }

    #[cfg(not(feature = "url-ingestion"))]
    {
        let _ = config;
        Err(XbergError::UnsupportedFormat(format!(
            "HTTP(S) URL extraction requires the 'url-ingestion' feature: {url}"
        )))
    }
}

/// **Archive Stage (`xberg-cpu`):** Unpack an archive container into its parent skeleton
/// document and raw child entries for Temporal child-workflow fan-out.
#[cfg(feature = "archives")]
pub fn stage_unpack_archive(
    content: &[u8],
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<crate::extractors::archive::UnpackedArchive> {
    crate::extractors::archive::unpack_archive_for_temporal(content, mime_type, config)
}

/// **Standalone Chunk Stage (`xberg-cpu`):** Split text into chunks using Xberg's chunker.
#[cfg(feature = "chunking")]
pub fn stage_chunk_text(text: &str, config: &crate::core::config::ChunkingConfig) -> Result<Vec<String>> {
    let result = crate::chunking::chunk_text(text, config, None)?;
    Ok(result.chunks.into_iter().map(|c| c.content).collect())
}

/// **Standalone Embed Stage (`xberg-embed`):** Generate embeddings for texts using Xberg's
/// local ONNX, LLM, or plugin embedding backend.
#[cfg(feature = "embeddings")]
pub fn stage_embed_texts(texts: Vec<String>, config: &crate::core::config::EmbeddingConfig) -> Result<Vec<Vec<f32>>> {
    crate::embed_texts(texts, config)
}

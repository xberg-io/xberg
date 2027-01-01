//! OCR routing of the native PDF path: which pages are read by OCR, and what each route produced.

use super::OcrLayoutGateDecisions;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
use super::layout_runner::{FAILED_RENDER_PLACEHOLDER_SIDE, render_failure_placeholder};
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
use super::markdown_layout_page_usable_for_native;
#[cfg(feature = "layout-detection")]
use super::markdown_layout_reusable_for_ocr;
use super::native_auto_route;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
use super::native_layout_readers_configured;
use super::page_model::{MarkdownLayout, MixedOcrPages, NativeExtraction, WholePageOcr};
#[cfg(ocr_native)]
use super::picture_layer;
use super::{
    PageOcrLayoutContext, automatic_ocr_backend_is_registered, extraction_method_after_mixed_ocr,
    failed_ocr_fallback_is_total_loss, native_page_texts_for_restore, native_text_stopped_by_time_limit,
    near_empty_ocr_fallback_applies, ocr, restore_discarded_page_reads, run_ocr_with_layout_pages,
    scanned_pages_to_ocr, unmapped_glyphs,
};
use crate::Result;
use crate::core::config::ExtractionConfig;
#[cfg(feature = "layout-detection")]
use crate::pdf::structure::types::LayoutHint;
use crate::types::ExtractionMethod;
use crate::types::internal::InternalDocument;

/// What the OCR routes of `extract_core_native_with_layout_pages` produced, kept apart from the
/// native extraction so each route fills only the parts it owns.
#[derive(Default)]
pub(super) struct OcrRoutingState {
    pub(super) tables: Vec<crate::types::Table>,
    pub(super) elements: Vec<crate::types::OcrElement>,
    pub(super) coordinate_frames: Vec<crate::types::OcrPageCoordinateFrame>,
    pub(super) internal_doc: Option<InternalDocument>,
    pub(super) llm_usage: Vec<crate::types::LlmUsage>,
    pub(super) page_texts: Option<Vec<String>>,
    pub(super) document_page_texts: Option<Vec<String>>,
    pub(super) results_map: Option<ahash::AHashMap<u32, String>>,
    /// Pages whose text layer an OCR read proved wrong, so their native tables never print. ~keep
    pub(super) refused_layer_pages: Vec<u32>,
    pub(super) structured_pages: Option<ahash::AHashMap<u32, InternalDocument>>,
    #[cfg(ocr_native)]
    pub(super) picture_pages: ahash::AHashMap<u32, picture_layer::RetainedPicturePage>,
    pub(super) page_rasters: Option<Vec<crate::types::ExtractedImage>>,
    pub(super) formulas: Vec<crate::types::Formula>,
    pub(super) preprocessing_by_page: ahash::AHashMap<u32, crate::types::ImagePreprocessingMetadata>,
    pub(super) confidence_by_page: ahash::AHashMap<u32, crate::types::page::PageOcrConfidence>,
    pub(super) fallback_warnings: Vec<crate::types::ProcessingWarning>,
    pub(super) page_failures: Vec<crate::types::OcrPageFailure>,
    pub(super) layout_gate_audit: OcrLayoutGateDecisions,
    /// Whether the pages that keep their layer print the native text and not the structure, as without the read of
    /// the added pages (#4836).
    pub(super) structure_omits_native_text: bool,
    #[cfg(feature = "formula-recognition")]
    pub(super) mixed_formula_layout_inputs: Option<ocr::MixedFormulaLayout>,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
pub(super) type NativeOnlyLayoutInputs = (
    Option<Vec<std::sync::Arc<image::RgbImage>>>,
    Option<Vec<crate::layout::DetectionResult>>,
    Option<crate::core::config::acceleration::AccelerationConfig>,
);

#[cfg(feature = "layout-detection")]
pub(super) struct MarkdownLayoutInputs<'a> {
    pub(super) images: &'a mut Option<Vec<std::sync::Arc<image::RgbImage>>>,
    pub(super) detections: &'a mut Option<Vec<crate::layout::DetectionResult>>,
    pub(super) acceleration_override: &'a mut Option<crate::core::config::acceleration::AccelerationConfig>,
    pub(super) rendered_pages: &'a mut Vec<bool>,
    /// Positions of the pages whose raster omitted an image that exceeded the image budget: OCR
    /// renders its own, and no native reader crops them.
    pub(super) degraded_pages: &'a [usize],
    #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
    pub(super) native_only: &'a mut Option<NativeOnlyLayoutInputs>,
}

#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
impl MarkdownLayoutInputs<'_> {
    /// Copies the reusable Markdown inputs together with the provider their layout run ended on. ~keep
    pub(super) fn clone_for_native_reads(&self) -> NativeOnlyLayoutInputs {
        (
            self.images.clone(),
            self.detections.clone(),
            self.acceleration_override.clone(),
        )
    }
}

/// The native extraction's view the OCR routes decide from.
pub(super) struct OcrRouteInputs<'a> {
    pub(super) content: &'a bytes::Bytes,
    pub(super) config: &'a ExtractionConfig,
    pub(super) path: Option<&'a std::path::Path>,
    pub(super) layout_pages: Option<&'a crate::core::layout_pages::LayoutPageSelection>,
    pub(super) pdf_metadata: &'a crate::pdf::metadata::PdfExtractionMetadata,
    pub(super) tables: &'a [crate::types::Table],
    pub(super) boundaries: Option<&'a [crate::types::PageBoundary]>,
    pub(super) page_contents: Option<&'a [crate::types::PageContent]>,
    pub(super) has_pre_rendered_doc: bool,
    pub(super) outlined_ocr_pages: &'a mut super::extraction::OutlinedPages,
    #[cfg(feature = "layout-detection")]
    pub(super) layout: MarkdownLayoutInputs<'a>,
    /// Layout inputs a hidden-layer probe resolved for a structured read kept after it.
    #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
    pub(super) probe_layout_inputs: Option<ocr::PreparedLayoutInputs>,
}

/// The native read of each page, for the pages an OCR run leaves empty.
#[derive(Clone, Copy)]
pub(super) struct NativePageSources<'a> {
    pub(super) config: &'a ExtractionConfig,
    pub(super) page_contents: Option<&'a [crate::types::PageContent]>,
    pub(super) boundaries: Option<&'a [crate::types::PageBoundary]>,
}

impl<'a> OcrRouteInputs<'a> {
    pub(super) fn page_sources(&self) -> NativePageSources<'a> {
        NativePageSources {
            config: self.config,
            page_contents: self.page_contents,
            boundaries: self.boundaries,
        }
    }
}

/// Chooses the pages to read with OCR, reads them into `routing` and returns the resulting text,
/// which is taken out of `native`.
pub(super) async fn route_native_pages(
    content: &bytes::Bytes,
    config: &ExtractionConfig,
    path: Option<&std::path::Path>,
    layout_pages: Option<&crate::core::layout_pages::LayoutPageSelection>,
    native: &mut NativeExtraction,
    #[cfg_attr(not(feature = "layout-detection"), allow(unused_variables))] layout: &mut MarkdownLayout,
    routing: &mut OcrRoutingState,
) -> Result<(String, ExtractionMethod)> {
    #[cfg(feature = "layout-detection")]
    withhold_unreusable_layout(
        config,
        content,
        layout.gate_decisions.as_deref(),
        layout.hints.as_deref_mut(),
        MarkdownLayoutInputs {
            images: &mut layout.images,
            detections: &mut layout.detections,
            acceleration_override: &mut layout.acceleration_override,
            rendered_pages: &mut layout.rendered_pages,
            degraded_pages: &layout.degraded_pages,
            #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
            native_only: &mut layout.native_only,
        },
    );

    let native_text = std::mem::take(&mut native.text);
    // A route replaces the text of the pages it reads. The structure is held against the text before that. ~keep
    let original_text = (!native.outlined_ocr_pages.uncovered.is_empty()).then(|| native_text.clone());
    let (text, extraction_method) = route_native_text(
        &mut OcrRouteInputs {
            content,
            config,
            path,
            layout_pages,
            pdf_metadata: &native.metadata,
            tables: &native.tables,
            boundaries: native.boundaries.as_deref(),
            page_contents: native.page_contents.as_deref(),
            has_pre_rendered_doc: native.document.is_some(),
            outlined_ocr_pages: &mut native.outlined_ocr_pages,
            #[cfg(feature = "layout-detection")]
            layout: MarkdownLayoutInputs {
                images: &mut layout.images,
                detections: &mut layout.detections,
                acceleration_override: &mut layout.acceleration_override,
                rendered_pages: &mut layout.rendered_pages,
                degraded_pages: &layout.degraded_pages,
                #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
                native_only: &mut layout.native_only,
            },
            #[cfg(all(feature = "layout-detection", feature = "ocr", not(target_arch = "wasm32")))]
            probe_layout_inputs: None,
        },
        routing,
        native_text,
    )
    .await?;
    // Without its added pages such a document is not mixed, and its structure is held against its text. ~keep
    let added = &native.outlined_ocr_pages.uncovered;
    let only_added = |read: &ahash::AHashMap<u32, String>| read.keys().all(|page| added.contains(page));
    if extraction_method == ExtractionMethod::Mixed
        && routing.results_map.as_ref().is_some_and(only_added)
        && let (Some(document), Some(original_text)) = (native.document.as_ref(), original_text)
    {
        routing.structure_omits_native_text = super::structure_omits_native_text(document, &original_text);
    }
    Ok((text, extraction_method))
}

pub(super) async fn route_native_text(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
) -> Result<(String, ExtractionMethod)> {
    let config = route.config;
    if config.effective_disable_ocr() || native_text_stopped_by_time_limit(config) {
        Ok((native_text, ExtractionMethod::Native))
    } else if config.ocr_mode.forces_all() {
        route_force_ocr(route, routing, native_text).await
    } else if let Some(ocr_pages) = config.requested_ocr_pages() {
        route_force_ocr_pages(route, routing, native_text, &ocr_pages).await
    } else if let Some(scanned_pages) = scanned_pages_to_ocr(config, route.pdf_metadata, &native_text, route.boundaries)
        .filter(|_| config.ocr.is_some() || automatic_ocr_backend_is_registered(route.config.plugins()))
    {
        route_scanned_pages(route, routing, native_text, scanned_pages).await
    } else {
        route_auto_or_native(route, routing, native_text).await
    }
}

/// The automatic route: the quality gate, or the pages a detector or an empty-of-text layer selects.
async fn route_auto_or_native(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
) -> Result<(String, ExtractionMethod)> {
    use native_auto_route::{GateScope, route_auto_fallback};

    let config = route.config;
    let scanned_pages = route.pdf_metadata.pdf_specific.scanned_pages.as_deref().unwrap_or(&[]);
    let no_text = native_auto_route::no_text_pages(config, scanned_pages, route.boundaries, &native_text);
    let scope = if near_empty_ocr_fallback_applies(config, &native_text) {
        GateScope::Full
    } else if route.outlined_ocr_pages.has_pages() {
        GateScope::ProsePictures
    } else if !no_text.is_empty() && automatic_ocr_backend_is_registered(route.config.plugins()) {
        return read_symbol_layer_pages(route, routing, native_text, &no_text).await;
    } else {
        return Ok((native_text, ExtractionMethod::Native));
    };
    route_auto_fallback(route, routing, native_text, scope, &no_text).await
}

/// Runs a read of `pages` pages that the caller did not ask for. The time limit does not fail the
/// extraction: the page loop starts no batch that the time left does not cover, and a read that does not
/// come back is dropped. `None` then: the native text stays, with a warning.
pub(super) async fn read_within_limit<T>(
    config: &ExtractionConfig,
    routing: &mut OcrRoutingState,
    pages: usize,
    run: impl std::future::Future<Output = T>,
) -> Option<T> {
    // A build without the async runtime has no time limit to keep. ~keep
    let _ = (&config, &routing, pages);
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    if let Some(token) = config.runtime.cancel_token.as_ref() {
        token.pace_page_reads();
        // The page loop paces itself. This bound is for a read that does not come back. ~keep
        if let Some((deadline, end_work)) = token.page_read_pace() {
            let left = deadline
                .saturating_duration_since(crate::core::clock::now())
                .saturating_sub(end_work);
            let run = tokio::time::timeout(left, run).await.ok();
            if run.is_none() {
                token.note_stage_cut();
                crate::core::diagnostics::push_warning(
                    &mut routing.fallback_warnings,
                    "timeout",
                    format!(
                        "OCR did not finish within extraction_timeout_secs, so the text layer of {pages} pages \
                         is kept."
                    ),
                );
            }
            return run;
        }
    }
    Some(run.await)
}

/// Reads the pages whose text layer holds no text, when nothing else selects a page. The caller did
/// not ask for OCR, so neither a failed read nor the time limit fails the extraction: the native text
/// stays, with the pages that were read in time. The pages go through the per-page route even when
/// they are the whole document, because only that route keeps native text and stops between pages.
async fn read_symbol_layer_pages(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    pages: &[u32],
) -> Result<(String, ExtractionMethod)> {
    let Some(bounds) = route.boundaries else {
        return Ok((native_text, ExtractionMethod::Native));
    };
    let config = route.config;
    let fabricated = route.pdf_metadata.pdf_specific.fabricated_text_pages.as_deref();
    let run = ocr::extract_mixed_ocr_native_with_layout_pages(
        &native_text,
        bounds,
        (pages, fabricated.unwrap_or(&[])),
        route.content,
        config,
        route.layout_pages,
        (&[], &[]),
    );
    let Some(run) = read_within_limit(config, routing, pages.len(), run).await else {
        return Ok((native_text, ExtractionMethod::Native));
    };
    match run {
        Ok(mixed_run) => Ok(adopt_mixed_run(routing, mixed_run)),
        Err(error @ crate::XbergError::Cancelled) => Err(error),
        Err(error) => {
            tracing::warn!(
                target: "xberg::extractors::pdf",
                error = %error.pdf_ocr_trace_category(),
                failing_pages = ?pages,
                "OCR of pages with a text layer of symbols failed; using native text"
            );
            routing
                .page_failures
                .extend(ocr::route_level_ocr_page_failures(pages, &error, &native_text, bounds));
            crate::core::diagnostics::push_warning(
                &mut routing.fallback_warnings,
                "ocr",
                format!(
                    "OCR failed ({error}), so the text layer of {} pages is kept.",
                    pages.len()
                ),
            );
            Ok((native_text, ExtractionMethod::Native))
        }
    }
}

pub(super) fn proof_5991_enabled() -> bool {
    std::env::var_os("XBERG_PROOF_5991_OWNERSHIP").is_some()
}

pub(super) fn proof_5991_context(config: &ExtractionConfig) -> (&'static str, &'static str, bool) {
    let mode = if config.ocr_mode.forces_all() {
        "force"
    } else if config.requests_scanned_pages() {
        "scanned"
    } else {
        "other"
    };
    let format = match config.output_format {
        crate::core::config::OutputFormat::Plain => "plain",
        crate::core::config::OutputFormat::Markdown => "markdown",
        _ => "other",
    };
    let explicit = config.ocr.as_ref().is_some_and(|ocr| ocr.quality_thresholds.is_some());
    (mode, format, explicit)
}

#[allow(clippy::print_stderr)]
pub(super) fn proof_5991_document(config: &ExtractionConfig, stage: &str, doc: Option<&InternalDocument>) {
    if !proof_5991_enabled() {
        return;
    }
    let (mode, format, explicit) = proof_5991_context(config);
    let count_numbers = |text: &str| {
        text.split_whitespace()
            .filter(|word| word.bytes().any(|byte| byte.is_ascii_digit()))
            .count()
    };
    let (mut body_numbers, mut other_numbers, mut table_numbers, mut rows, mut tables) = (0, 0, 0, 0, 0);
    if let Some(doc) = doc {
        use crate::types::{document_structure::ContentLayer, internal::ElementKind};
        for element in &doc.elements {
            if matches!(element.kind, ElementKind::Table { .. }) {
                continue;
            }
            if element.layer == ContentLayer::Body {
                body_numbers += count_numbers(&element.text);
            } else {
                other_numbers += count_numbers(&element.text);
            }
        }
        tables = doc.tables.len();
        for table in &doc.tables {
            rows += table.cells.len();
            table_numbers += table
                .cells
                .iter()
                .flatten()
                .map(|cell| count_numbers(cell))
                .sum::<usize>();
        }
    }
    eprintln!(
        "proof5991_document mode={mode} format={format} explicit={explicit} stage={stage} present={} body_numbers={body_numbers} other_numbers={other_numbers} table_numbers={table_numbers} rows={rows} tables={tables}",
        doc.is_some(),
    );
}

#[allow(clippy::print_stderr)]
pub(in crate::extractors::pdf) fn proof_5991_numeric_read(
    config: &ExtractionConfig,
    stage: &str,
    page: u32,
    text: &str,
) {
    if std::env::var_os("XBERG_PROOF_5991_OWNERSHIP").is_none() {
        return;
    }
    use sha2::{Digest, Sha256};

    let (mode, format, explicit_thresholds) = proof_5991_context(config);
    let mut digest = Sha256::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '-' | '+'));
        if word.bytes().any(|byte| byte.is_ascii_digit()) {
            if count > 0 {
                digest.update(b"\0");
            }
            digest.update(word.as_bytes());
            count += 1;
        }
    }
    eprintln!(
        "proof5991_ownership mode={mode} format={format} stage={stage} page={page} explicit_thresholds={explicit_thresholds} numbers={count} order_sha={}",
        hex::encode(digest.finalize())
    );
}

async fn route_force_ocr(
    route: &mut OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
) -> Result<(String, ExtractionMethod)> {
    routing.refused_layer_pages = route.outlined_ocr_pages.covered_layer.clone();
    let (content, config, path, layout_pages) = (route.content, route.config, route.path, route.layout_pages);
    let run = run_ocr_with_layout_pages(
        content,
        config,
        path,
        PageOcrLayoutContext {
            pages: layout_pages,
            hints: super::unmapped_text_hints(route.pdf_metadata),
            #[cfg(feature = "layout-detection")]
            rendered_layout_pages: std::mem::take(route.layout.rendered_pages),
        },
        #[cfg(feature = "layout-detection")]
        route.layout.images.take(),
        #[cfg(feature = "layout-detection")]
        route.layout.detections.take(),
        #[cfg(feature = "layout-detection")]
        route.layout.acceleration_override.take(),
    )
    .await;
    match run {
        Ok(run) => Ok(adopt_forced_ocr_run(route, routing, &native_text, run)),
        Err(failure) => {
            let Some(refusal) = failure
                .vlm_escalation_refusal
                .as_deref()
                .filter(|_| !failed_ocr_fallback_is_total_loss(&native_text))
            else {
                return Err(failure.error);
            };
            super::ensure_pdf_not_cancelled(config)?;
            routing.fallback_warnings.push(crate::types::ProcessingWarning {
                source: "ocr_pipeline".into(),
                message: refusal.to_owned().into(),
            });
            routing.page_failures.extend(ocr::failed_run_page_failures(
                &failure,
                route.pdf_metadata.pdf_specific.page_count.unwrap_or(0),
                &native_text,
                route.boundaries.unwrap_or(&[]),
            ));
            Ok((native_text, ExtractionMethod::Native))
        }
    }
}

/// Adopts a forced whole-document OCR run: its warnings, the native pages whose OCR text is empty,
/// and the document it produced.
fn adopt_forced_ocr_run(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: &str,
    run: WholePageOcr,
) -> (String, ExtractionMethod) {
    let WholePageOcr {
        text: mut ocr_text,
        tables: ocr_tbls,
        elements: ocr_elems,
        document: mut ocr_doc,
        llm_usage,
        page_texts: ocr_pts,
        page_rasters: ocr_rstrs,
        formulas,
        preprocessing_by_page: preprocessing,
        confidence_by_page: page_ocr_confidence,
        layout_gate_audit: gate_audit,
        layout_warning,
        layout_render_warnings: layout_glyph_drop_warnings,
        discarded_visible_native_page: _,
    } = run;
    for (index, text) in ocr_pts.iter().enumerate() {
        proof_5991_numeric_read(route.config, "whole_read", (index + 1) as u32, text);
    }
    proof_5991_numeric_read(route.config, "whole_text", 0, &ocr_text);
    proof_5991_document(route.config, "adopted", ocr_doc.as_ref());
    if let Some(warning) = layout_warning {
        crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
    }
    for warning in layout_glyph_drop_warnings {
        crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
    }
    restore_discarded_pages(
        route.page_sources(),
        &[],
        routing,
        native_text,
        &mut ocr_text,
        &mut ocr_doc,
        &ocr_pts,
    );
    routing.layout_gate_audit = gate_audit;
    routing.tables = ocr_tbls;
    routing.elements = ocr_elems;
    routing.internal_doc = ocr_doc;
    routing.llm_usage = llm_usage;
    routing.page_texts = Some(ocr_pts);
    routing.page_rasters = ocr_rstrs;
    routing.formulas = formulas;
    routing.preprocessing_by_page = preprocessing;
    routing.confidence_by_page = page_ocr_confidence;
    (ocr_text, ExtractionMethod::Ocr)
}

/// Restores the native read of pages the run left with empty OCR text and warns about the glyphs
/// the restore could not recover. The native text of a page in `untrusted_pages` stays out.
pub(super) fn restore_discarded_pages(
    sources: NativePageSources<'_>,
    untrusted_pages: &[u32],
    routing: &mut OcrRoutingState,
    native_text: &str,
    ocr_text: &mut String,
    ocr_doc: &mut Option<InternalDocument>,
    ocr_pts: &[String],
) {
    if !ocr_pts.iter().any(|page| page.trim().is_empty()) {
        return;
    }
    let mut native_pages = native_page_texts_for_restore(sources.page_contents, native_text, sources.boundaries);
    for (page, native) in (1u32..).zip(&mut native_pages) {
        if untrusted_pages.contains(&page) {
            native.clear();
        }
    }
    let Some((pages, lost_glyphs)) =
        restore_discarded_page_reads(ocr_text, ocr_doc, ocr_pts, &native_pages, sources.config)
    else {
        return;
    };
    routing.document_page_texts = Some(pages);
    let total_lost = lost_glyphs.iter().map(|&(_, lost)| lost).sum();
    if let Some(warning) = unmapped_glyphs::lost_glyph_warning(total_lost, sources.config) {
        crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
    }
    for (page, lost) in lost_glyphs {
        if let Some(warning) = unmapped_glyphs::unrecovered_page_glyph_warning(page, lost) {
            crate::core::diagnostics::push_warning_deduped(&mut routing.fallback_warnings, warning);
        }
    }
}

async fn route_force_ocr_pages(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    ocr_pages: &[u32],
) -> Result<(String, ExtractionMethod)> {
    let (content, config, layout_pages, boundaries) =
        (route.content, route.config, route.layout_pages, route.boundaries);
    routing.refused_layer_pages = route.outlined_ocr_pages.covered_layer.clone();
    let unmapped_pages = route
        .pdf_metadata
        .pdf_specific
        .fabricated_text_pages
        .as_deref()
        .unwrap_or(&[]);
    Ok(if !ocr_pages.is_empty() {
        if let Some(bounds) = boundaries {
            if !bounds.is_empty() {
                let mixed_run = ocr::extract_mixed_ocr_native_with_band_pages(
                    &native_text,
                    bounds,
                    (ocr_pages, unmapped_pages),
                    content,
                    config,
                    layout_pages,
                    ocr::NativeKeptPages {
                        refused_layer: &route.outlined_ocr_pages.covered_layer,
                        ..Default::default()
                    },
                )
                .await?;
                adopt_mixed_run(routing, mixed_run)
            } else {
                tracing::warn!(
                    target: "xberg::extractors::pdf",
                    "force_ocr_pages set but no page boundaries available; using native text"
                );
                (native_text, ExtractionMethod::Native)
            }
        } else {
            tracing::warn!(
                target: "xberg::extractors::pdf",
                "force_ocr_pages set but no page boundaries available; using native text"
            );
            (native_text, ExtractionMethod::Native)
        }
    } else {
        (native_text, ExtractionMethod::Native)
    })
}

#[allow(clippy::print_stderr)]
async fn route_scanned_pages(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    mut scanned_pages: Vec<u32>,
) -> Result<(String, ExtractionMethod)> {
    // A covered table can be missed by scan detection. Read it as well, and
    // prevent the covered native layer from being restored during reconciliation.
    routing.refused_layer_pages = route.outlined_ocr_pages.covered_layer.clone();
    scanned_pages.extend(routing.refused_layer_pages.iter().copied());
    scanned_pages.sort_unstable();
    scanned_pages.dedup();
    if proof_5991_enabled() {
        let (_, format, explicit) = proof_5991_context(route.config);
        for page in &scanned_pages {
            let outlined = &route.outlined_ocr_pages;
            eprintln!(
                "proof5991_layer format={format} explicit={explicit} page={page} intrinsic={} covered={}",
                outlined.hidden_layer.contains(page) || outlined.long_hidden_layer.contains(page),
                outlined.covered_layer.contains(page),
            );
        }
    }
    Ok(
        // A scanner's invisible sidecar passes the gate below, so detected
        // pages are selected before it runs. ~keep
        if let Some(bounds) = route.boundaries
            && !bounds.is_empty()
        {
            read_scanned_pages(route, routing, native_text, bounds, &scanned_pages).await?
        } else {
            tracing::warn!(
                target: "xberg::extractors::pdf",
                "scanned pages detected but no page boundaries available; using native text"
            );
            (native_text, ExtractionMethod::Native)
        },
    )
}

async fn read_scanned_pages(
    route: &OcrRouteInputs<'_>,
    routing: &mut OcrRoutingState,
    native_text: String,
    bounds: &[crate::types::PageBoundary],
    scanned_pages: &[u32],
) -> Result<(String, ExtractionMethod)> {
    let (content, config, layout_pages, pdf_metadata) =
        (route.content, route.config, route.layout_pages, route.pdf_metadata);
    // This OCR run is AUTOMATIC -- scanned-page detection asked for it, the
    // caller did not -- so a failure here must degrade to the native text rather
    // than abort, exactly as the quality-gate fallback below already does. With
    // `ocr-pipeline` enabled and no backend registered (a legitimate feature
    // selection: `ocr` implies `ocr-pipeline`, not the reverse) the `?` that used
    // to be here failed an ordinary PDF extraction that never requested OCR. The
    // EXPLICIT sites (`force_ocr_pages` above, `ocr_inline_images`) keep their
    // hard error, because there the caller asked for something the build cannot
    // do. See GH#1610. ~keep
    let selected_run = ocr::extract_mixed_ocr_native_with_band_pages(
        &native_text,
        bounds,
        (
            scanned_pages,
            pdf_metadata
                .pdf_specific
                .fabricated_text_pages
                .as_deref()
                .unwrap_or(&[]),
        ),
        content,
        config,
        layout_pages,
        ocr::NativeKeptPages {
            refused_layer: &route.outlined_ocr_pages.covered_layer,
            ..Default::default()
        },
    )
    .await;
    Ok(match selected_run {
        Ok(mixed_run) => {
            for (&page, text) in &mixed_run.pages.results_map {
                proof_5991_numeric_read(config, "scanned_selected", page, text);
            }
            proof_5991_numeric_read(config, "scanned_joined", 0, &mixed_run.pages.text);
            adopt_scanned_run(routing, mixed_run, scanned_pages)
        }
        Err(e @ crate::XbergError::Cancelled) => return Err(e),
        Err(e) => scanned_pages_failed(routing, native_text, bounds, scanned_pages, e)?,
    })
}

fn adopt_scanned_run(
    routing: &mut OcrRoutingState,
    mixed_run: ocr::MixedOcrRun,
    scanned_pages: &[u32],
) -> (String, ExtractionMethod) {
    let (mixed, method) = adopt_mixed_run(routing, mixed_run);
    // `Mixed` must mean "OCR contributed text", not "OCR was attempted". When every
    // candidate page was rejected (blank render, failed decode, empty backend output)
    // nothing was replaced and the result IS the native text -- reporting `Mixed` there
    // tells a caller the document was OCR'd when it was not, which is how a silent
    // whole-document OCR failure reads as success. ~keep
    match method {
        ExtractionMethod::Mixed => (mixed, method),
        _ => {
            tracing::warn!(
                target: "xberg::extractors::pdf",
                candidate_pages = scanned_pages.len(),
                "OCR was attempted on every detected scanned page but no page produced usable \
                text; reporting the native extraction method rather than `mixed`"
            );
            (mixed, ExtractionMethod::Native)
        }
    }
}

/// Adopts a mixed native/OCR run into `routing`, returning the text and extraction method it
/// produced. Every route that reads a subset of pages goes through here so the adopted fields stay
/// in one place.
pub(super) fn adopt_mixed_run(
    routing: &mut OcrRoutingState,
    mixed_run: ocr::MixedOcrRun,
) -> (String, ExtractionMethod) {
    #[cfg(feature = "formula-recognition")]
    {
        routing.mixed_formula_layout_inputs = mixed_run.formula_layout_inputs;
    }
    let MixedOcrPages {
        text: mixed,
        results_map,
        structured_pages: mixed_structured_pages,
        llm_usage: mixed_llm_usage,
        page_rasters: mixed_rstrs,
        formulas: mixed_formulas,
        preprocessing_by_page: mixed_preprocessing,
        confidence_by_page: mixed_ocr_confidence,
        warnings: mixed_warnings,
        page_failures: mixed_page_failures,
    } = mixed_run.pages;
    let extraction_method = extraction_method_after_mixed_ocr(&results_map);
    routing.llm_usage.extend(mixed_llm_usage);
    routing.results_map = Some(results_map);
    routing.structured_pages = Some(mixed_structured_pages);
    routing.page_rasters = mixed_rstrs;
    if !mixed_formulas.is_empty() {
        routing.formulas = mixed_formulas;
    }
    routing.preprocessing_by_page.extend(mixed_preprocessing);
    routing.confidence_by_page.extend(mixed_ocr_confidence);
    routing.page_failures.extend(mixed_page_failures);
    routing.fallback_warnings.extend(mixed_warnings);
    (mixed, extraction_method)
}

fn scanned_pages_failed(
    routing: &mut OcrRoutingState,
    native_text: String,
    bounds: &[crate::types::PageBoundary],
    scanned_pages: &[u32],
    e: crate::XbergError,
) -> Result<(String, ExtractionMethod)> {
    tracing::warn!(
        target: "xberg::extractors::pdf",
        error = %e.pdf_ocr_trace_category(),
        candidate_pages = ?scanned_pages,
        "Automatic OCR of detected scanned pages failed; using native text extraction result"
    );
    if failed_ocr_fallback_is_total_loss(&native_text) {
        return Err(e);
    }
    routing.page_failures.extend(ocr::route_level_ocr_page_failures(
        scanned_pages,
        &e,
        &native_text,
        bounds,
    ));
    routing.fallback_warnings.push(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("ocr"),
        message: std::borrow::Cow::Owned(format!(
            "Automatic OCR of detected scanned pages {scanned_pages:?} failed ({e}); those \
                                 pages retain their native text, which may be empty or incomplete."
        )),
    });
    Ok((native_text, ExtractionMethod::Native))
}

// These values exist only with layout detection; keep the reuse gate in the same cfg block. ~keep
#[cfg(feature = "layout-detection")]
pub(super) fn withhold_unreusable_layout(
    config: &ExtractionConfig,
    content: &bytes::Bytes,
    markdown_layout_gate_decisions: Option<&[crate::pdf::layout_gate::PageGateDecision]>,
    #[cfg_attr(
        not(any(feature = "formula-recognition", feature = "liter-llm")),
        allow(unused_variables)
    )]
    markdown_layout_hints: Option<&mut [Vec<LayoutHint>]>,
    layout: MarkdownLayoutInputs<'_>,
) {
    let markdown_page_rotations = layout
        .images
        .as_ref()
        .map(|images| {
            crate::pdf::render::get_page_rotations_from_bytes(content, images.len(), &super::pdf_reopen(config))
        })
        .unwrap_or_default();
    let rasters_pruned = layout
        .images
        .as_deref()
        .is_some_and(super::layout_runner::layout_rasters_pruned);
    // The markdown rasters ignore the `images` block (#4300); OCR renders at the DPI it asks for. ~keep
    if config.images.is_some()
        || rasters_pruned
        || !layout.degraded_pages.is_empty()
        || !markdown_layout_reusable_for_ocr(markdown_layout_gate_decisions, &markdown_page_rotations)
    {
        // The held rasters keep the provider that their layout run ended on; OCR reuses neither. ~keep
        let native_inputs = (
            layout.images.take(),
            layout.detections.take(),
            layout.acceleration_override.take(),
        );
        #[cfg(any(feature = "formula-recognition", feature = "liter-llm"))]
        {
            // Keep the rasters only when this run configures a native reader of them.
            if native_layout_readers_configured(config) {
                *layout.native_only = usable_native_layout_inputs(
                    native_inputs,
                    markdown_layout_hints,
                    &markdown_page_rotations,
                    layout.degraded_pages,
                );
            }
        }
        #[cfg(not(any(feature = "formula-recognition", feature = "liter-llm")))]
        drop(native_inputs);
    }
}

/// The markdown layout inputs the native readers may read, or `None` when no page is usable.
/// Each unusable page takes the auto gate's skipped-page shape (a placeholder raster, no
/// detections and no hints), so the readers pass over it while every page keeps its index;
/// its raster is freed here. Hints and detections are cleared together because the region
/// reader skips a page whose counts differ.
#[cfg(all(
    feature = "layout-detection",
    any(feature = "formula-recognition", feature = "liter-llm")
))]
pub(super) fn usable_native_layout_inputs(
    (mut images, mut detections, acceleration): NativeOnlyLayoutInputs,
    mut hints: Option<&mut [Vec<LayoutHint>]>,
    page_rotations: &[u32],
    degraded_pages: &[usize],
) -> Option<NativeOnlyLayoutInputs> {
    let usable = |page_index: usize, rotation: u32| {
        markdown_layout_page_usable_for_native(rotation) && !degraded_pages.contains(&page_index)
    };
    if !page_rotations
        .iter()
        .enumerate()
        .any(|(page_index, &rotation)| usable(page_index, rotation))
    {
        return None;
    }
    let mut withheld_pages = 0usize;
    for (page_index, &rotation) in page_rotations.iter().enumerate() {
        if usable(page_index, rotation) {
            continue;
        }
        withheld_pages += 1;
        if let Some(image) = images.as_mut().and_then(|images| images.get_mut(page_index)) {
            *image = std::sync::Arc::new(render_failure_placeholder());
        }
        if let Some(detection) = detections
            .as_mut()
            .and_then(|detections| detections.get_mut(page_index))
        {
            *detection = crate::layout::DetectionResult::new(
                FAILED_RENDER_PLACEHOLDER_SIDE,
                FAILED_RENDER_PLACEHOLDER_SIDE,
                Vec::new(),
            );
        }
        if let Some(page_hints) = hints.as_deref_mut().and_then(|hints| hints.get_mut(page_index)) {
            page_hints.clear();
        }
    }
    if withheld_pages != 0 {
        tracing::debug!(
            withheld_pages,
            pages = page_rotations.len(),
            "rotated and image-omitted pages withheld from layout formula recognition and region VLM"
        );
    }
    Some((images, detections, acceleration))
}

#[cfg(all(
    test,
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]
mod limit_tests {
    use super::*;
    use crate::cancellation::CancellationToken;
    use std::time::Duration;

    fn limited(limit: Duration) -> (ExtractionConfig, CancellationToken) {
        let token = CancellationToken::new();
        token.set_deadline(crate::core::clock::now() + limit);
        let config = ExtractionConfig {
            runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
            ..Default::default()
        };
        (config, token)
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_that_does_not_come_back_is_a_cut_stage() {
        let _clock = crate::core::clock::follow_timers();
        let (config, token) = limited(Duration::from_millis(50));
        let mut routing = OcrRoutingState::default();
        let run = read_within_limit(&config, &mut routing, 1, std::future::pending::<()>()).await;
        assert!(run.is_none());
        assert!(token.result_is_partial(), "a result without the read is not cached");
        assert_eq!(routing.fallback_warnings.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_leaves_the_time_that_the_work_after_it_needs() {
        let _clock = crate::core::clock::follow_timers();
        let (config, _) = limited(Duration::from_millis(600));
        // The work before the read took 400 ms, so the work after it needs more than the 200 ms left. ~keep
        tokio::time::sleep(Duration::from_millis(400)).await;
        let read = tokio::time::sleep(Duration::from_millis(50));
        let run = read_within_limit(&config, &mut OcrRoutingState::default(), 1, read).await;
        assert!(run.is_none());
    }
}

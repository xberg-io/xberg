//! Per-region VLM extraction for PDF layout regions.
//!
//! [`region_plan`] picks the regions: `layout.vlm_regions` sends `Table` (and opt-in `Picture`)
//! regions with PaddleOCR-VL's task prompts, otherwise `vlm_fallback != Disabled` sends
//! `Picture`, `Table` and `Other` regions with xberg's prompts. This module crops them from the
//! page raster, calls the VLM via [`crate::llm::region_extractor`], and splices the resulting
//! markdown back into the assembled document at the region's original position.
//! A table or other region's answer replaces the native tables and body paragraphs inside
//! it, matched by box, when it carries at least 90% of their words; the rest stay and the
//! answer is added beside them, as is a figure's description.
//! Native paragraphs have a box only when the PDF is built as a structured document
//! (`needs_structured_extraction` in `extraction.rs`), so on the flat path (Plain, Json
//! and other formats not built from Markdown) they stay, OCR paragraphs merged in with
//! boxes aside, and the answer goes after the page's last element.
//! The region and the text are compared in PDF user space, the MediaBox origin
//! included. On a rotated page a region can miss the text it covers.
//! Formula regions take `formula_model: vlm` in `extractors::pdf` instead, which asks them as one
//! batch here and checks each answer against its text layer with `text_layer_share`.
//!
//! Only compiled when `liter-llm` + `layout-detection` are both enabled
//! (not on Windows).

#![cfg(all(feature = "liter-llm", feature = "layout-detection"))]

use std::borrow::Cow;
use std::io::Cursor;

use image::{ExtendedColorType, ImageEncoder};

use crate::RegionKind;
use crate::core::config::layout::VlmRegionConfig;
use crate::core::config::{ExtractionConfig, LlmConfig, VlmFallbackPolicy};
use crate::extractors::security::{SecurityLimits, VlmEscalationBudget};
use crate::layout::{DetectionResult, LayoutDetection};
use crate::llm::region_extractor::extract_region_with_params;
use crate::llm::vlm_ocr::RequestParams;
#[cfg(feature = "formula-recognition")]
use crate::pdf::native::math_latex::glyphs::greek_command;
use crate::pdf::structure::types::{LayoutHint, LayoutHintClass};
use crate::types::BoundingBox;
use crate::types::LlmUsage;
use crate::types::document_structure::ContentLayer;
use crate::types::internal::{
    ElementKind, ElementSource, InternalDocument, InternalElement, MARKDOWN_LINE_BREAKS_ATTRIBUTE, Relationship,
    RelationshipKind, RelationshipTarget,
};

/// Minimum confidence threshold for a layout hint to trigger VLM region extraction.
const MIN_REGION_CONFIDENCE: f32 = 0.6;

/// Minimum pixel area for a cropped region to be sent to VLM.
///
/// Regions smaller than this are skipped — they are unlikely to contain meaningful
/// content and would waste VLM API tokens.
const MIN_REGION_PIXEL_AREA: u32 = 1_000;

/// Share of a native element's area that must lie inside a table or other region for
/// the region's answer to replace it. Above one half, an element belongs to at most one
/// of two disjoint regions, and the margin absorbs jitter between the layout box and the
/// native geometry. An element straddling the edge is kept, as is one the answer does not
/// carry ([`take_if_carried`]): duplicated text over lost text.
const REPLACE_CONTAINMENT: f64 = 0.6;

/// A VLM-extracted markdown string and the page index it belongs to.
pub(crate) struct RegionVlmResult {
    /// 0-based page index.
    pub page_index: usize,
    /// Markdown text from the VLM.
    pub markdown: String,
    /// The layout hint that triggered this extraction. Used by [`inject_region_results`]
    /// to splice the result at the region's original position rather than at the end
    /// of the page.
    pub hint: LayoutHint,
}

/// The region reads of a document: the answers, the zero-based pages whose regions were not
/// sent because the document's VLM escalation budget had no slot for them, and the usage of every
/// answered request, refused and empty answers included.
pub(crate) struct RegionVlmReads {
    pub results: Vec<RegionVlmResult>,
    pub refused_pages: Vec<usize>,
    pub usage: Vec<LlmUsage>,
}

/// Maps a layout hint class to the [`RegionKind`] that should handle it via VLM,
/// or `None` if the class should stay on the classical extraction path.
///
/// - [`LayoutHintClass::Picture`] → [`RegionKind::Figure`]: figures/diagrams never
///   have usable classical text.
/// - [`LayoutHintClass::Table`] → [`RegionKind::DenseTable`]: classical table
///   reconstruction is prone to garbling dense/borderless tables.
/// - [`LayoutHintClass::Other`] → [`RegionKind::ComplexLayout`]: by definition, a
///   region the classical layout classifier could not categorise.
///
/// Wrapper classes with dedicated classical handling (`Form`, `KeyValueRegion`,
/// `DocumentIndex`) are intentionally excluded to avoid double-processing regions
/// that already extract cleanly.
const fn region_kind_for_hint(class_name: LayoutHintClass) -> Option<RegionKind> {
    match class_name {
        LayoutHintClass::Picture => Some(RegionKind::Figure),
        LayoutHintClass::Table => Some(RegionKind::DenseTable),
        LayoutHintClass::Other => Some(RegionKind::ComplexLayout),
        _ => None,
    }
}

/// Whether a region's answer stands in for the native content inside it. A figure's
/// description does not transcribe the labels or text drawn in the figure.
const fn answer_replaces_native(class_name: LayoutHintClass) -> bool {
    matches!(class_name, LayoutHintClass::Table | LayoutHintClass::Other)
}

/// PaddleOCR-VL's table task prompt; it answers in OTSL.
pub(crate) const DEFAULT_TABLE_PROMPT: &str = "Table Recognition:";

/// PaddleOCR-VL's formula task prompt.
#[cfg(feature = "formula-recognition")]
pub(crate) const DEFAULT_FORMULA_PROMPT: &str = "Formula Recognition:";

/// `max_tokens` for a formula crop, or `ocr.vlm_config.max_tokens` when lower: a display formula
/// never needs more, and an answer that runs to it is a loop, refused as cut off.
#[cfg(feature = "formula-recognition")]
const FORMULA_MAX_TOKENS: u64 = 1024;

/// Share of a formula answer's letters and digits the region's text layer must also hold
/// ([`text_layer_share`]) for the answer to replace it. Low on purpose: on 634 formula regions of eight
/// arXiv papers no answer under a 0.9 share was worse than its text layer, so the bar only refuses an
/// answer sharing almost nothing with the region, such as a crop of the wrong region.
#[cfg(feature = "formula-recognition")]
pub(crate) const MIN_FORMULA_TEXT_LAYER_SHARE: f32 = 0.3;

/// The formula prompt: `layout.vlm_regions.formula_prompt`, or PaddleOCR-VL's.
#[cfg(feature = "formula-recognition")]
pub(crate) fn formula_prompt(layout: &crate::core::config::LayoutDetectionConfig) -> String {
    layout
        .vlm_regions
        .as_ref()
        .and_then(|regions| regions.formula_prompt.clone())
        .unwrap_or_else(|| DEFAULT_FORMULA_PROMPT.to_string())
}

/// The VLM layout regions are sent to, which regions go, and the budget they draw from.
pub(crate) struct RegionPlan<'a> {
    pub llm: &'a LlmConfig,
    pub regions: Option<&'a VlmRegionConfig>,
    /// The escalation budget when region reads are escalation; a refused page keeps its native content.
    pub budget: Option<&'a VlmEscalationBudget>,
}

/// `None` without `ocr.vlm_config` or when nothing is selected; `vlm_regions` alone selects when
/// both are set. Its reads are primary, so only `vlm_fallback`'s draw from the escalation budget.
/// Disabled OCR does not stop it: it skips page OCR only, and a region is read only when a VLM is
/// configured for it.
pub(crate) fn region_plan(config: &ExtractionConfig) -> Option<RegionPlan<'_>> {
    let ocr = config.ocr.as_ref()?;
    let llm = ocr.vlm_config.as_ref()?;
    let regions = config.layout.as_ref().and_then(|layout| layout.vlm_regions.as_ref());
    match regions {
        Some(regions) if !regions.tables && !regions.figures => return None,
        None if ocr.vlm_fallback == VlmFallbackPolicy::Disabled => return None,
        _ => {}
    }
    let budget = if regions.is_none() {
        super::ocr::region_budget(config)
    } else {
        None
    };
    Some(RegionPlan { llm, regions, budget })
}

impl<'a> RegionPlan<'a> {
    /// The region kind and prompt override for `class_name`, or `None` to keep the text layer.
    pub(crate) fn route(&self, class_name: LayoutHintClass) -> Option<(RegionKind, Option<&'a str>)> {
        let Some(regions) = self.regions else {
            return region_kind_for_hint(class_name).map(|kind| (kind, None));
        };
        match class_name {
            LayoutHintClass::Table if regions.tables => Some((
                RegionKind::DenseTable,
                Some(regions.table_prompt.as_deref().unwrap_or(DEFAULT_TABLE_PROMPT)),
            )),
            LayoutHintClass::Picture if regions.figures => Some((RegionKind::Figure, None)),
            _ => None,
        }
    }
}

/// One VLM request: a region crop as PNG, its page and index among that page's hints, and how to ask.
pub(crate) struct VlmRequest {
    pub png: Vec<u8>,
    pub page: usize,
    pub region: usize,
    pub kind: RegionKind,
    pub prompt: Option<String>,
    pub reject_truncated: bool,
    pub max_tokens: Option<u64>,
}

impl VlmRequest {
    /// A table answer cut off at `max_tokens` misses the rows it never reached, so it is refused.
    pub(crate) fn region(
        png: Vec<u8>,
        (page, region): (usize, usize),
        kind: RegionKind,
        prompt: Option<String>,
    ) -> Self {
        Self {
            png,
            page,
            region,
            kind,
            prompt,
            reject_truncated: kind == RegionKind::DenseTable,
            max_tokens: None,
        }
    }

    /// A formula crop's request, capped at [`FORMULA_MAX_TOKENS`]; a cut-off answer is refused, so
    /// the formula keeps its text layer.
    #[cfg(feature = "formula-recognition")]
    pub(crate) fn formula(png: Vec<u8>, (page, region): (usize, usize), prompt: String, llm: &LlmConfig) -> Self {
        Self {
            png,
            page,
            region,
            kind: RegionKind::ComplexLayout,
            prompt: Some(prompt),
            reject_truncated: true,
            max_tokens: Some(
                llm.max_tokens
                    .map_or(FORMULA_MAX_TOKENS, |max| max.min(FORMULA_MAX_TOKENS)),
            ),
        }
    }
}

/// Ask the VLM one request; a task prompt (one of its own) has one right answer, so temperature 0.
/// The usage comes back beside a refused or empty answer too, since the provider billed it.
pub(crate) async fn ask_vlm_one(
    request: &VlmRequest,
    llm_config: &LlmConfig,
) -> (crate::Result<String>, Option<LlmUsage>) {
    let params = RequestParams {
        temperature: request.prompt.is_some().then_some(0.0),
        max_tokens: request.max_tokens,
    };
    let answer = extract_region_with_params(
        &request.png,
        "image/png",
        request.kind,
        llm_config,
        request.prompt.as_deref(),
        params,
    )
    .await;
    let (text, usage) = match answer {
        Ok(answer) => answer,
        Err(error) => {
            let usage = crate::llm::usage::usage_from_error(&error);
            return (Err(error), usage);
        }
    };
    let truncated = usage.as_ref().and_then(|usage| usage.finish_reason.as_deref()) == Some("length");
    if request.reject_truncated && truncated {
        let error = crate::XbergError::ocr(format!(
            "VLM answer cut off at max_tokens={:?} (finish_reason=length); keeping the text layer",
            request.max_tokens.or(llm_config.max_tokens)
        ));
        return (Err(error), usage);
    }
    (Ok(text), usage)
}

/// Which batch an [`ask_vlm_many`] call is, as its `VLM batch` log line names it.
#[derive(Clone, Copy)]
pub(crate) enum VlmBatchKind {
    Region,
    #[cfg(feature = "formula-recognition")]
    Formula,
}

impl VlmBatchKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Region => "region",
            #[cfg(feature = "formula-recognition")]
            Self::Formula => "formula",
        }
    }

    const fn usage_source(self) -> &'static str {
        match self {
            Self::Region => "vlm_region",
            #[cfg(feature = "formula-recognition")]
            Self::Formula => "vlm_formula",
        }
    }
}

/// One [`ask_vlm_many`] result: the answer, its usage and its latency in ms.
pub(crate) type VlmAnswer = (crate::Result<String>, Option<LlmUsage>, u64);

/// Results in input order. A request is drawn only when a slot is free, so a lazy `requests` holds
/// at most `concurrency` encoded crops at once. Each usage is recorded under `kind`'s source.
pub(crate) async fn ask_vlm_many(
    kind: VlmBatchKind,
    requests: impl ExactSizeIterator<Item = crate::Result<VlmRequest>>,
    llm_config: &LlmConfig,
    concurrency: usize,
) -> Vec<VlmAnswer> {
    let total = requests.len();
    let batch_started = web_time::Instant::now();
    let mut results: Vec<Option<VlmAnswer>> = (0..total).map(|_| None).collect();
    let mut pending = requests.enumerate();
    let mut spawned = std::collections::HashMap::new();
    let mut set = tokio::task::JoinSet::new();
    loop {
        while set.len() < concurrency {
            let Some((index, request)) = pending.next() else { break };
            let request = match request {
                Ok(request) => request,
                Err(error) => {
                    results[index] = Some((Err(error), None, 0));
                    continue;
                }
            };
            let origin = (request.page, request.region);
            let llm_config = llm_config.clone();
            let task = set.spawn(crate::llm::transport::inherit(async move {
                let started = web_time::Instant::now();
                let (answer, mut usage) = ask_vlm_one(&request, &llm_config).await;
                if let Some(usage) = usage.as_mut()
                    && (usage.source.is_empty() || usage.source == "vlm_ocr")
                {
                    usage.source = kind.usage_source().to_string();
                }
                (index, (answer, usage, started.elapsed().as_millis() as u64))
            }));
            spawned.insert(task.id(), origin);
        }
        let Some(joined) = set.join_next().await else { break };
        match joined {
            Ok((index, answer)) => results[index] = Some(answer),
            Err(error) => {
                let (page, region) = spawned.get(&error.id()).copied().unwrap_or_default();
                tracing::warn!(page, region, error = %error, "VLM region task failed");
            }
        }
    }
    let results: Vec<VlmAnswer> = results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                let error = crate::XbergError::ocr("VLM region task failed".to_string());
                (Err(error), None, 0)
            })
        })
        .collect();
    if total > 0 {
        tracing::info!(
            target: "xberg::region_vlm",
            kind = kind.as_str(),
            requests = total,
            concurrency,
            wall_ms = batch_started.elapsed().as_millis() as u64,
            sum_ms = results.iter().map(|(_, _, ms)| *ms).sum::<u64>(),
            "VLM batch"
        );
    }
    results
}

/// Extract markdown from the VLM for the regions `plan` routes, across all pages.
///
/// Every page's regions are asked as one batch ([`ask_vlm_many`]); whether an answer replaces
/// native content is decided later, by [`inject_region_results`].
///
/// # Arguments
///
/// * `layout_images` — One rasterised `RgbImage` per page (same order as `layout_hints`).
/// * `layout_hints` — Per-page layout detection results, each a `Vec<LayoutHint>`.
/// * `layout_detections` — The pixel-space detections each page's hints were converted from, one to one.
/// * `plan` - The VLM, the region selection and the escalation budget ([`region_plan`]).
///
/// # Returns
///
/// One [`RegionVlmResult`] per successfully extracted region, the pages refused by the budget and
/// the usage of the requests, in request order.
/// Errors from individual regions are logged as warnings but do not propagate —
/// a VLM failure on one region must not abort the whole extraction.
pub(crate) async fn extract_vlm_regions(
    layout_images: &[std::sync::Arc<image::RgbImage>],
    layout_hints: &[Vec<LayoutHint>],
    layout_detections: &[DetectionResult],
    plan: &RegionPlan<'_>,
) -> RegionVlmReads {
    let mut jobs: Vec<(usize, usize, &LayoutHint, RegionCrop<'_>)> = Vec::new();
    let mut refused_pages: Vec<usize> = Vec::new();

    for (page_index, ((page_image, hints), detection)) in layout_images
        .iter()
        .zip(layout_hints.iter())
        .zip(layout_detections.iter())
        .enumerate()
    {
        let Some(detections) = paired_detections(page_index, hints, detection) else {
            continue;
        };
        for (region_index, (hint, det)) in hints.iter().zip(detections).enumerate() {
            let Some(crop) = region_crop(page_index, page_image, hint, det, plan) else {
                continue;
            };
            if plan.budget.is_some_and(|budget| !budget.try_admit(page_index)) {
                tracing::debug!(
                    page = page_index,
                    "VLM region extraction skipped, per-document page limit reached"
                );
                refused_pages.push(page_index);
                break;
            }
            jobs.push((page_index, region_index, hint, crop));
        }
    }

    let requests = jobs.iter().map(|&(page_index, region_index, hint, crop)| {
        region_request((page_index, region_index), &layout_images[page_index], hint, crop)
    });
    // The client queues past `max_concurrency` anyway; bounding the batch by it keeps the crops lazy.
    let concurrency = plan.llm.max_concurrency.unwrap_or(1).max(1);
    let answers = ask_vlm_many(VlmBatchKind::Region, requests, plan.llm, concurrency).await;
    let mut usage = Vec::new();
    let results = jobs
        .iter()
        .zip(answers)
        .filter_map(|(&(page_index, _, hint, (kind, ..)), (answer, request_usage, _ms))| {
            usage.extend(request_usage);
            finish_region(page_index, hint, kind, answer)
        })
        .collect();
    RegionVlmReads {
        results,
        refused_pages,
        usage,
    }
}

/// Returns a page's layout detections only when they pair one to one with its hints.
fn paired_detections<'a>(
    page_index: usize,
    hints: &[LayoutHint],
    detection: &'a DetectionResult,
) -> Option<&'a [LayoutDetection]> {
    if hints.len() != detection.detections.len() {
        tracing::warn!(
            page = page_index,
            hints = hints.len(),
            detections = detection.detections.len(),
            "layout hints and detections disagree; skipping VLM regions on this page"
        );
        return None;
    }
    Some(&detection.detections)
}

/// PNG-encodes a cropped region, logging and returning `None` on encode failure so a
/// single bad crop suppresses only that region rather than aborting extraction.
pub(crate) fn encode_region_png(page_index: usize, crop: &image::RgbImage) -> Option<Vec<u8>> {
    let mut png_buf = Cursor::new(Vec::<u8>::new());
    let encode_result = image::codecs::png::PngEncoder::new(&mut png_buf).write_image(
        crop.as_raw(),
        crop.width(),
        crop.height(),
        ExtendedColorType::Rgb8,
    );
    if let Err(e) = encode_result {
        tracing::warn!(
            page = page_index,
            error = %e,
            "failed to PNG-encode region crop; skipping VLM call"
        );
        return None;
    }
    Some(png_buf.into_inner())
}

type RegionCrop<'a> = (RegionKind, Option<&'a str>, (u32, u32, u32, u32));

/// Returns the region kind, the prompt override and the pixel crop `(x, y, w, h)` for `hint`, cut
/// from its detection `det`, or `None` when the hint is below confidence or not routed by `plan`,
/// or the crop is empty or under `MIN_REGION_PIXEL_AREA`.
fn region_crop<'a>(
    page_index: usize,
    page_image: &image::RgbImage,
    hint: &LayoutHint,
    det: &LayoutDetection,
    plan: &RegionPlan<'a>,
) -> Option<RegionCrop<'a>> {
    if hint.confidence < MIN_REGION_CONFIDENCE {
        return None;
    }

    let (region_kind, prompt) = plan.route(hint.class_name)?;

    let (x_left, y_top, crop_w, crop_h) = det.bbox.clamp_to_image(page_image.width(), page_image.height())?;

    if crop_w * crop_h < MIN_REGION_PIXEL_AREA {
        tracing::trace!(
            page = page_index,
            crop_w,
            crop_h,
            "region too small for VLM extraction; skipping"
        );
        return None;
    }

    Some((region_kind, prompt, (x_left, y_top, crop_w, crop_h)))
}

/// The VLM request for a single routed region, or an error when its crop fails to encode.
fn region_request(
    (page_index, region_index): (usize, usize),
    page_image: &image::RgbImage,
    hint: &LayoutHint,
    (region_kind, prompt, (x_left, y_top, crop_w, crop_h)): RegionCrop<'_>,
) -> crate::Result<VlmRequest> {
    let crop = image::imageops::crop_imm(page_image, x_left, y_top, crop_w, crop_h).to_image();
    let png = encode_region_png(page_index, &crop)
        .ok_or_else(|| crate::XbergError::ocr("region crop failed to PNG-encode".to_string()))?;

    tracing::debug!(
        page = page_index,
        region_kind = ?region_kind,
        confidence = hint.confidence,
        crop_w,
        crop_h,
        "sending region to VLM"
    );

    Ok(VlmRequest::region(
        png,
        (page_index, region_index),
        region_kind,
        prompt.map(str::to_string),
    ))
}

/// A region's answer as a result, or `None` when the call failed or came back empty.
fn finish_region(
    page_index: usize,
    hint: &LayoutHint,
    region_kind: RegionKind,
    answer: crate::Result<String>,
) -> Option<RegionVlmResult> {
    match answer {
        Ok(markdown) => {
            let trimmed = markdown.trim();
            if trimmed.is_empty() {
                return None;
            }
            let table = (region_kind == RegionKind::DenseTable)
                .then(|| otsl_table_markdown(trimmed))
                .flatten();
            Some(RegionVlmResult {
                page_index,
                markdown: table.unwrap_or_else(|| trimmed.to_string()),
                hint: hint.clone(),
            })
        }
        Err(e) => {
            crate::core::extractor::cacheability::block_publication_after_stage_failure(&e);
            tracing::warn!(
                page = page_index,
                region_kind = ?region_kind,
                error = %e.pdf_ocr_trace_category(),
                "VLM region extraction failed; region suppressed"
            );
            None
        }
    }
}

/// An OTSL table answer as a GFM table, a merged cell's text repeated across its span.
fn otsl_table_markdown(answer: &str) -> Option<String> {
    let mut cells = crate::extraction::doctags::otsl_table_cells(answer)?;
    for cell in cells.iter_mut().flatten() {
        *cell = escape_cell_markdown(&clean_otsl_cell(cell));
    }
    let markdown = crate::rendering::common::render_table_markdown(&cells);
    (!markdown.is_empty()).then_some(markdown)
}

/// A cell's text as Markdown that [`parse_table_answer`] reads back as that text. `|` is left to
/// the table writer; a `$..$` span is escaped too, as the parse writes a cell's math back in dollars.
fn escape_cell_markdown(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len() + 8);
    for c in cell.chars() {
        if c.is_ascii_punctuation() && c != '|' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// PaddleOCR-VL breaks a cell's lines with a literal `\n` or a `<br>` and writes inline math as
/// `\(...\)`; GFM wants none of them. Inside math a `\n` opens a command (`\nu`, `\neq`).
fn clean_otsl_cell(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut in_math = false;
    let mut rest = cell;
    while let Some(c) = rest.chars().next() {
        if let Some(len) = break_tag_len(rest) {
            out.push(' ');
            rest = &rest[len..];
            continue;
        }
        let after = &rest[c.len_utf8()..];
        let consumed = match (c, after.chars().next()) {
            ('\\', Some('(')) if !in_math => {
                in_math = true;
                out.push('$');
                2
            }
            ('\\', Some(')')) if in_math => {
                in_math = false;
                out.push('$');
                2
            }
            ('\\', Some('n')) if !in_math => {
                out.push(' ');
                2
            }
            _ => {
                out.push(c);
                c.len_utf8()
            }
        };
        rest = &rest[consumed..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn break_tag_len(text: &str) -> Option<usize> {
    let end = text.strip_prefix('<')?.find(['<', '>'])? + 1;
    (text.as_bytes()[end] == b'>' && crate::extraction::ocr_markdown::is_break_tag(&text[..=end])).then_some(end + 1)
}

/// Finds the index in `elements` at which a region with top edge `hint_top` (PDF
/// coordinate space, y=0 at page bottom) belonging to `page_num` should be spliced.
///
/// Scans elements belonging to `page_num` and returns the index of the first one
/// whose bounding box starts below `hint_top` (i.e. the region sits above it in
/// reading order) — the new element is inserted right before that element. If no
/// element on the page has a bbox positioned below the region, the region is
/// inserted immediately after the last element of that page. If the page has no
/// elements at all, it is inserted right before the first element of the next
/// page, or at the end of the document if there is none.
fn find_insertion_index(elements: &[crate::types::internal::InternalElement], page_num: u32, hint_top: f32) -> usize {
    let mut insert_at = elements.len();
    for (index, element) in elements.iter().enumerate() {
        match element.page {
            Some(page) if page == page_num => {
                if let Some(bbox) = element.bbox
                    && (bbox.y1 as f32) < hint_top
                {
                    return index;
                }
                insert_at = index + 1;
            }
            Some(page) if page > page_num => return insert_at.min(index),
            _ => {}
        }
    }
    insert_at
}

/// Shifts every `Relationship` index at or past `from_index` by one position.
///
/// `InternalDocument::elements` is documented as append-only during extraction
/// precisely because `Relationship::source` and `RelationshipTarget::Index` store
/// raw positions into that vector (e.g. caption-to-figure links set up in
/// `pdf::structure::assembly`). Splicing a new element into the middle of
/// `elements` — as [`inject_region_results`] does to land VLM output at its
/// anchor — must shift those already-recorded indices in lockstep, or the
/// relationship silently starts pointing at the wrong element.
fn shift_relationship_indices(document: &mut crate::types::internal::InternalDocument, from_index: usize) {
    let Ok(from_index) = u32::try_from(from_index) else {
        return;
    };
    for relationship in &mut document.relationships {
        if relationship.source >= from_index {
            relationship.source += 1;
        }
        if let RelationshipTarget::Index(target_index) = &mut relationship.target
            && *target_index >= from_index
        {
            *target_index += 1;
        }
    }
}

/// Inserts `element` at `at` and returns its final index. The assembly emits page breaks
/// only between pages with content, so the first element on an empty page (a scan) gets
/// its own breaks; without them it is attributed to the previous page. Container starts
/// carry no page, so it goes before any that open the next page, not inside its list.
fn splice_element(
    document: &mut crate::types::internal::InternalDocument,
    mut at: usize,
    element: crate::types::internal::InternalElement,
) -> usize {
    let is_content = |element: &InternalElement| !matches!(element.kind, ElementKind::PageBreak);
    let first_on_page = element.page.is_some()
        && !document
            .elements
            .iter()
            .any(|existing| existing.page == element.page && is_content(existing));
    if first_on_page {
        while at > 0 && document.elements[at - 1].kind.is_container_start() && document.elements[at - 1].page.is_none()
        {
            at -= 1;
        }
    }
    if first_on_page && at > 0 && is_content(&document.elements[at - 1]) {
        insert_element(document, at, InternalElement::text(ElementKind::PageBreak, "", 0));
        at += 1;
    }
    insert_element(document, at, element);
    if first_on_page && document.elements.get(at + 1).is_some_and(is_content) {
        insert_element(document, at + 1, InternalElement::text(ElementKind::PageBreak, "", 0));
    }
    at
}

fn insert_element(
    document: &mut crate::types::internal::InternalDocument,
    at: usize,
    element: crate::types::internal::InternalElement,
) {
    shift_relationship_indices(document, at);
    document.elements.insert(at, element);
}

/// Share of `inner`'s area inside the hint's box, both in PDF points. The hint needs no corner swap:
/// `region_crop` refuses an inverted detection, and an inverted hint overlaps no element anyway.
fn contained_share(inner: &BoundingBox, hint: &LayoutHint) -> f64 {
    let (left, right) = (f64::from(hint.left), f64::from(hint.right));
    let (bottom, top) = (f64::from(hint.bottom), f64::from(hint.top));
    let (x0, x1) = (inner.x0.min(inner.x1), inner.x0.max(inner.x1));
    let (y0, y1) = (inner.y0.min(inner.y1), inner.y0.max(inner.y1));
    let area = (x1 - x0) * (y1 - y0);
    let width = (x1.min(right) - x0.max(left)).max(0.0);
    let height = (y1.min(top) - y0.max(bottom)).max(0.0);
    if area > 0.0 { width * height / area } else { 0.0 }
}

/// Page and box of an element; a table element without its own falls back to its table's.
fn element_page_box(document: &InternalDocument, element: &InternalElement) -> Option<(u32, BoundingBox)> {
    let table = match element.kind {
        ElementKind::Table { table_index } => document.tables.get(table_index as usize),
        _ => None,
    };
    let page = element.page.or(table.map(|table| table.page_number))?;
    let bbox = element.bbox.or(table.and_then(|table| table.bounding_box))?;
    Some((page, bbox))
}

/// Whether `element` is mostly inside the region's box on its page.
fn inside_region(document: &InternalDocument, element: &InternalElement, page_num: u32, hint: &LayoutHint) -> bool {
    element_page_box(document, element)
        .is_some_and(|(page, bbox)| page == page_num && contained_share(&bbox, hint) >= REPLACE_CONTAINMENT)
}

/// Whether an answer may stand in for `element`: a table, or a body paragraph that is not linked as
/// a caption. Either goes only if the answer carries its words ([`take_if_carried`]). Everything else stays.
fn replaceable(element: &InternalElement, is_caption: bool) -> bool {
    match element.kind {
        ElementKind::Table { .. } => true,
        ElementKind::Paragraph => !is_caption && element.layer == ContentLayer::Body,
        _ => false,
    }
}

/// Whether `answer`'s remaining words carry at least `OCR_MERGE_POLICY.min_table_token_representation` of `element`'s
/// (a table's are its cells'); if so the matched words are taken out, so two elements cannot claim one,
/// and otherwise nothing is. An element of fewer than ten alphanumeric runs ([`region_token_multiset`]) needs
/// every one; one with none stays. ~keep
/// A region answer can be degenerate (a repeated symbol, an invented table, a cut-off transcription),
/// and replacing native text with it loses that text, while a missed match only prints it twice.
fn take_if_carried(
    document: &InternalDocument,
    element: &InternalElement,
    answer: &mut ahash::AHashMap<String, usize>,
) -> bool {
    let words = match element.kind {
        ElementKind::Table { table_index } => {
            let cells = document.tables.get(table_index as usize).into_iter();
            region_token_multiset(cells.flat_map(|table| table.cells.iter().flatten()).map(String::as_str))
        }
        _ => region_token_multiset([element.text.as_str()]),
    };
    super::reconcile::take_if_represented(words, answer)
}

/// Words of an answer and of the native text it may replace, as a consumable multiset: lowercased
/// alphanumeric runs, keeping a `,` or `.` between two digits (`18,100`, `1.5`) and a `-`, U+2212 or
/// U+2013 that opens a number as `-`, and every other character a separator. A VLM writes `18,100$^{5}$`,
/// `$hm^{2}$` or `Asian- American` where the text layer has `5 18,100`, `hm 2` or `Asian-American`, which
/// whitespace words count as different words. A LaTeX command (`\frac`) is kept as a word: only the
/// native side's words must be carried, so an extra one in the answer costs nothing, while skipping the
/// letters after a backslash would drop the parts of a path such as `C:\Program Files`.
/// Not `token_multiset`: it also decides, with no VLM, whether a native table is already in the text.
fn region_token_multiset<'a>(texts: impl IntoIterator<Item = &'a str>) -> ahash::AHashMap<String, usize> {
    let mut tokens = ahash::AHashMap::<String, usize>::new();
    let mut word = String::new();
    for text in texts {
        // The trailing space ends the text's last word. ~keep
        let mut chars = text.chars().chain([' ']).peekable();
        while let Some(character) = chars.next() {
            let joins_digits = matches!(character, ',' | '.')
                && word.ends_with(|previous: char| previous.is_ascii_digit())
                && chars.peek().is_some_and(char::is_ascii_digit);
            // A minus that opens a value is part of it: dropping it made `-12` and `12` the same
            // word, so an answer that lost the sign could replace the native text that kept it.
            // A mid-word hyphen stays a separator, keeping `Asian-American` and `2018-2024` apart
            // from their spaced or hyphen-less spellings. U+2212 is the minus a text layer carries.
            // A text layer may also print the minus as an en dash (U+2013), which inside a range
            // still separates. ~keep
            let opens_signed_number = matches!(character, '-' | '\u{2212}' | '\u{2013}')
                && word.is_empty()
                && chars.peek().is_some_and(char::is_ascii_digit);
            if character.is_alphanumeric() || joins_digits {
                word.push(character);
                continue;
            }
            if opens_signed_number {
                word.push('-');
                continue;
            }
            if !word.is_empty() {
                *tokens.entry(word.to_lowercase()).or_default() += 1;
                word.clear();
            }
        }
    }
    tokens
}

// Bytes this thread's `answer_text_for_words` calls searched for a `<` or a `>`, so a test can prove the scan is
// linear without timing it. ~keep
#[cfg(test)]
thread_local! {
    static ANSWER_BYTES_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `answer` with every tag turned into a space, so the word count sees the cells of `<br>` line breaks and of
/// an HTML table as the native table's words; a pipe needs nothing, being a separator to [`region_token_multiset`].
/// A tag is `<` followed by a letter, `/` or `!` up to the next `>`; any other `<` stays text. The scan
/// moves forward only, so the cost is linear in the answer's length.
fn answer_text_for_words(answer: &str) -> String {
    let mut text = String::with_capacity(answer.len());
    let mut rest = answer;
    while let Some(open) = rest.find('<') {
        #[cfg(test)]
        ANSWER_BYTES_SCANNED.set(ANSWER_BYTES_SCANNED.get() + open + 1);
        text.push_str(&rest[..open]);
        let tail = &rest[open + 1..];
        let starts_tag = tail.starts_with(|c: char| c.is_ascii_alphabetic() || c == '/' || c == '!');
        if !starts_tag {
            text.push('<');
            rest = tail;
            continue;
        }
        let close = tail.find('>');
        #[cfg(test)]
        ANSWER_BYTES_SCANNED.set(ANSWER_BYTES_SCANNED.get() + close.map_or(tail.len(), |close| close + 1));
        let Some(close) = close else {
            // No `>` remains, so no later tag can close: keep the rest as text, in one forward scan.
            text.push('<');
            rest = tail;
            break;
        };
        text.push(' ');
        rest = &tail[close + 1..];
    }
    text.push_str(rest);
    text
}

/// Also drops each container start and end pair the removal left with nothing inside, so the
/// answer is not spliced into an empty group and the page reads as empty to [`splice_element`].
fn drop_emptied_containers(elements: &[InternalElement], drop: &mut [bool]) {
    // (start index, holds a kept element, holds a dropped one)
    let mut open: Vec<(usize, bool, bool)> = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if element.kind.is_container_start() {
            open.push((index, false, false));
            continue;
        }
        let (kept, dropped) = if element.kind.is_container_end()
            && let Some((start, kept, dropped)) = open.pop()
        {
            let emptied = dropped && !kept;
            if emptied {
                drop[start] = true;
                drop[index] = true;
            }
            (!emptied, emptied)
        } else {
            (!drop[index], drop[index])
        };
        if let Some(parent) = open.last_mut() {
            parent.1 |= kept;
            parent.2 |= dropped;
        }
    }
}

/// Also drops a page break left leading or doubled by the removal, so a page emptied by it
/// reads as empty to [`splice_element`]. A trailing one needs no drop: the answer follows it.
fn drop_emptied_page_breaks(elements: &[InternalElement], drop: &mut [bool]) {
    let mut last_kept: Option<usize> = None;
    let mut removed_since = false;
    for (index, element) in elements.iter().enumerate() {
        if drop[index] {
            removed_since = true;
            continue;
        }
        let is_break = matches!(element.kind, ElementKind::PageBreak);
        let after_break = last_kept.is_none_or(|kept| matches!(elements[kept].kind, ElementKind::PageBreak));
        if is_break && removed_since && after_break {
            drop[index] = true;
            continue;
        }
        last_kept = Some(index);
        removed_since = false;
    }
}

/// Removes the elements flagged in `drop` and every relationship whose source or `Index` target is
/// one of them; the remaining indices are remapped. Not the OCR path's `remap_relationships`: it also drops
/// `Key` links that never resolved, which `resolve_relationships` reports in a warning later.
fn remove_elements(document: &mut InternalDocument, drop: &[bool]) {
    let mut next = 0u32;
    let new_index: Vec<Option<u32>> = drop
        .iter()
        .map(|dropped| {
            (!dropped).then(|| {
                next += 1;
                next - 1
            })
        })
        .collect();
    let mut flags = drop.iter();
    document.elements.retain(|_| !flags.next().copied().unwrap_or(false));
    document.relationships.retain_mut(|relationship| {
        let Some(source) = new_index.get(relationship.source as usize).copied().flatten() else {
            return false;
        };
        relationship.source = source;
        if let RelationshipTarget::Index(target) = &mut relationship.target {
            let Some(remapped) = new_index.get(*target as usize).copied().flatten() else {
                return false;
            };
            *target = remapped;
        }
        true
    });
}

/// Marks the elements a table or other region's `answer` replaces: the tables and body paragraphs mostly
/// inside the region whose words it carries. Nothing is changed, so an answer can still be refused.
fn plan_region_replacement(document: &InternalDocument, page_num: u32, hint: &LayoutHint, answer: &str) -> Vec<bool> {
    let captions: ahash::AHashSet<u32> = document
        .relationships
        .iter()
        .filter(|relationship| matches!(relationship.kind, RelationshipKind::Caption))
        .map(|relationship| relationship.source)
        .collect();
    let mut answer_words = region_token_multiset([answer_text_for_words(answer).as_str()]);
    let candidates: Vec<usize> = (0..document.elements.len())
        .filter(|&index| {
            let element = &document.elements[index];
            replaceable(element, captions.contains(&(index as u32))) && inside_region(document, element, page_num, hint)
        })
        .collect();
    let (tables, paragraphs): (Vec<usize>, Vec<usize>) = candidates
        .into_iter()
        .partition(|&index| matches!(document.elements[index].kind, ElementKind::Table { .. }));
    let mut drop = vec![false; document.elements.len()];
    // A passing table's cells are what the answer transcribes, so they spend their words first; otherwise a
    // title or note repeating a cell's words would be removed on the strength of the table's transcription. ~keep
    for index in tables.into_iter().chain(paragraphs) {
        drop[index] = take_if_carried(document, &document.elements[index], &mut answer_words);
    }
    drop
}

/// The native tables `drop` marks for replacement.
fn dropped_tables<'a>(document: &'a InternalDocument, drop: &'a [bool]) -> impl Iterator<Item = u32> + 'a {
    document
        .elements
        .iter()
        .zip(drop)
        .filter_map(|(element, dropped)| match element.kind {
            ElementKind::Table { table_index } if *dropped => Some(table_index),
            _ => None,
        })
}

fn table_cells<'a>(tables: impl IntoIterator<Item = &'a crate::types::Table>) -> usize {
    tables
        .into_iter()
        .map(|table| table.cells.iter().map(Vec::len).sum::<usize>())
        .sum()
}

/// Removes the elements `drop` marks ([`plan_region_replacement`]) and the containers and page breaks the
/// removal empties, reporting the replaced tables in `replaced_tables`. Neither `document.tables` nor any
/// prebuilt pages are touched here: [`inject_region_results`] drops the replaced tables when the answer brings
/// its own, and the caller then reconciles prebuilt `pages[n].tables`; prebuilt Plain or Json page content keeps
/// the native text, while page content rendered from the elements, and pages built from them, show the answer.
/// Returns where the removed content began in the remaining elements, and the depth of the first element
/// replaced, so the answer takes its place; `None` when that element has no page of its own, as the flat path's
/// table element pushed at the document's end, whose slot is not where its page is.
fn remove_region_content(
    document: &mut InternalDocument,
    page_num: u32,
    mut drop: Vec<bool>,
    replaced_tables: &mut Vec<u32>,
) -> Option<(usize, u16)> {
    let first = &document.elements[drop.iter().position(|dropped| *dropped)?];
    replaced_tables.extend(dropped_tables(document, &drop));
    let (depth, paged) = (first.depth, first.page == Some(page_num));
    drop_emptied_containers(&document.elements, &mut drop);
    drop_emptied_page_breaks(&document.elements, &mut drop);
    let at = drop.iter().take_while(|dropped| !**dropped).count();
    remove_elements(document, &drop);
    paged.then_some((at, depth))
}

/// Inject VLM-extracted region markdown into an `InternalDocument`.
///
/// A table or other region's answer first replaces the native tables and body paragraphs mostly
/// inside it ([`REPLACE_CONTAINMENT`]) whose words it carries ([`take_if_carried`]), and takes their
/// place: the position the removed content began at, and the depth of the first element replaced.
/// Any other answer, a figure's, one that replaced nothing or one whose replaced content had no page
/// of its own, is placed by [`find_insertion_index`] at depth 0. Placing a replacing answer by
/// geometry instead would land it inside a list or group that follows the table, since container
/// starts carry no box. Existing `Relationship` indices are remapped so caption/link relationships
/// recorded before the splice keep pointing at the correct element.
///
/// A table region's answer that holds a table is parsed like a VLM OCR page ([`parse_table_answer`]);
/// `limits` are the caller's security limits for that parse and for the document's tables together; an answer
/// over them leaves the native content it would replace, or stays as text when it replaces none, with a
/// processing warning. Any other answer is one paragraph; a table region's keeps
/// its lines in Markdown ([`MARKDOWN_LINE_BREAKS_ATTRIBUTE`]).
pub(crate) fn inject_region_results(
    document: &mut InternalDocument,
    results: Vec<RegionVlmResult>,
    limits: Option<&SecurityLimits>,
) {
    for result in results {
        let page_num = (result.page_index + 1) as u32;
        let is_table = result.hint.class_name == LayoutHintClass::Table;
        let (mut parsed, mut refused) = if is_table {
            match parse_table_answer(&result.markdown, limits, table_cells(&document.tables)) {
                Ok(parsed) => (parsed, None),
                Err(error) => (None, Some(error.to_string())),
            }
        } else {
            (None, None)
        };
        // A table region's answer is matched by what it transcribes, so a fence's language word cannot stand in
        // for a native cell: the parsed text and cells, else the answer without its wrapping fence. ~keep
        let matched_text = match &parsed {
            Some(answer) => Cow::Owned(parsed_answer_text(answer)),
            None if is_table => Cow::Borrowed(strip_wrapping_fence(&result.markdown)),
            None => Cow::Borrowed(result.markdown.as_str()),
        };
        let plan = answer_replaces_native(result.hint.class_name)
            .then(|| plan_region_replacement(document, page_num, &result.hint, &matched_text));
        if let Some(answer) = &parsed
            && let Some(reason) = over_table_budget(document, plan.as_deref(), answer, limits)
        {
            refused = Some(reason);
            parsed = None;
        }
        if let Some(reason) = refused {
            // A refused answer that would replace native content leaves it; one with nothing to replace (an image
            // of a table) is the only transcription of the region, so it stays as the paragraph of text. ~keep
            if plan.as_ref().is_some_and(|drop| drop.iter().any(|dropped| *dropped)) {
                refuse_answer(document, page_num, "kept the native content of a table region", &reason);
                continue;
            }
            refuse_answer(
                document,
                page_num,
                "kept the VLM answer of a table region as text",
                &reason,
            );
        }
        let mut replaced_tables = Vec::new();
        let replaced = plan.and_then(|drop| remove_region_content(document, page_num, drop, &mut replaced_tables));
        let (insert_at, depth) =
            replaced.unwrap_or_else(|| (find_insertion_index(&document.elements, page_num, result.hint.top), 0));
        let inserted_at = match parsed {
            Some(mut answer) => {
                answer.tag_untagged_sources(ElementSource::Vlm);
                // The answer's own tables stand in for the native ones it replaced, so `tables` lists each once. ~keep
                document.drop_orphaned_tables(&replaced_tables);
                let table_at = answer_table_position(document, page_num, &replaced_tables);
                splice_parsed_answer(document, (insert_at, depth), page_num, &result.hint, table_at, answer)
            }
            None => {
                let text = if is_table {
                    strip_wrapping_fence(&result.markdown).to_string()
                } else {
                    result.markdown
                };
                let mut answer = InternalElement::text(ElementKind::Paragraph, text, depth).with_page(page_num);
                if is_table {
                    answer
                        .attributes
                        .get_or_insert_with(Default::default)
                        .insert(MARKDOWN_LINE_BREAKS_ATTRIBUTE.to_string(), String::new());
                }
                answer.source = Some(ElementSource::Vlm);
                super::assign_unique_element_id(document, &mut answer);
                splice_element(document, insert_at, answer)
            }
        };
        tracing::debug!(page = page_num, inserted_at, "injected VLM region result into document");
    }
}

/// Where a parsed answer's tables go in `tables`, once the `replaced` native tables are dropped: at the first of
/// them, since none before it was dropped, or else before the first table of a later page, so `tables` stays in
/// page order.
fn answer_table_position(document: &InternalDocument, page_num: u32, replaced: &[u32]) -> usize {
    replaced.iter().min().map_or_else(
        || {
            document
                .tables
                .iter()
                .position(|table| table.page_number > page_num)
                .unwrap_or(document.tables.len())
        },
        |&first| first as usize,
    )
}

/// The text and table cells of a parsed answer, one space apart.
fn parsed_answer_text(answer: &InternalDocument) -> String {
    let elements = answer.elements.iter().map(|element| element.text.as_str());
    let cells = answer
        .tables
        .iter()
        .flat_map(|table| table.cells.iter().flatten().map(String::as_str));
    elements
        .chain(cells)
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Why `answer` may not join the document's tables, if it may not. `max_table_cells` bounds the whole
/// document: the tables it keeps, answers accepted before this one included, plus this answer's, less the native
/// tables `plan` replaces. An answer no larger than what it replaces never grows the document, so it is accepted
/// even when the native tables were already over. ~keep
fn over_table_budget(
    document: &InternalDocument,
    plan: Option<&[bool]>,
    answer: &InternalDocument,
    limits: Option<&SecurityLimits>,
) -> Option<String> {
    let budget = limits.map_or_else(|| SecurityLimits::default().max_table_cells, |l| l.max_table_cells);
    let mut replaced: Vec<u32> = plan
        .map(|drop| dropped_tables(document, drop).collect())
        .unwrap_or_default();
    replaced.sort_unstable();
    replaced.dedup();
    let replaced_cells = table_cells(replaced.iter().filter_map(|&index| document.tables.get(index as usize)));
    let retained = table_cells(&document.tables).saturating_sub(replaced_cells);
    let answer_cells = table_cells(&answer.tables);
    (retained.saturating_add(answer_cells) > budget && answer_cells > replaced_cells)
        .then(|| format!("its tables would take the document's tables over security_limits.max_table_cells ({budget})"))
}

/// Reports a table region's answer whose tables were refused: what was kept in its place, and why.
fn refuse_answer(document: &mut InternalDocument, page_num: u32, kept: &str, reason: &str) {
    document.processing_warnings.push(crate::types::ProcessingWarning {
        source: std::borrow::Cow::Borrowed("region_vlm"),
        message: std::borrow::Cow::Owned(format!(
            "page {page_num}: {kept}, since the tables of its VLM answer were refused: {reason}"
        )),
    });
}

/// A table region's answer parsed into lists, tables and paragraphs by the parser the VLM OCR route uses,
/// so its tables are tables: in `tables`, in the document structure and in every output format. One fence
/// around the whole answer (```` ``` ````, ```` ```markdown ````, ```` ```md ````), as chat models write, is
/// removed first. `Ok(None)` when the answer holds no table: one without is not spliced as structure, since
/// a degenerate one (`* * * ---`) parses into empty list items. Fails when the answer's tables exceed the
/// cell limit. That limit is raised to at least `document_cells`, the document's current table cells, so an
/// answer no larger than the tables it replaces reaches [`over_table_budget`], which bounds the document. ~keep
fn parse_table_answer(
    answer: &str,
    limits: Option<&SecurityLimits>,
    document_cells: usize,
) -> crate::Result<Option<InternalDocument>> {
    let mut limits = limits.cloned().unwrap_or_default();
    limits.max_table_cells = limits.max_table_cells.max(document_cells);
    Ok(
        crate::extraction::ocr_markdown::markdown_ocr_document(strip_wrapping_fence(answer), Some(&limits))?
            .filter(|document| !document.tables.is_empty()),
    )
}

/// The fence character and length a line opens with: three or more backticks or tildes.
fn fence_run(line: &str) -> Option<(char, usize)> {
    let fence = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let length = line.len() - line.trim_start_matches(fence).len();
    (length >= 3).then_some((fence, length))
}

/// `answer` without one fence (```` ``` ```` or `~~~`, untagged or tagged `markdown` or `md`) that opens on its
/// first line and closes on its last, with the same character, at least as long and nothing but whitespace
/// after it; or `answer` itself when it has no such fence or a line inside starts another fence.
fn strip_wrapping_fence(answer: &str) -> &str {
    let trimmed = answer.trim();
    let Some((opening, rest)) = trimmed.split_once('\n') else {
        return answer;
    };
    let opening = opening.trim_end();
    let Some((fence, length)) = fence_run(opening) else {
        return answer;
    };
    let info = opening[length..].trim();
    let tagged = info.is_empty() || info.eq_ignore_ascii_case("markdown") || info.eq_ignore_ascii_case("md");
    let (body, closing) = rest.rfind('\n').map_or(("", rest), |end| rest.split_at(end + 1));
    let closed = fence_run(closing).is_some_and(|(closing_fence, closing_length)| {
        closing_fence == fence && closing_length >= length && closing[closing_length..].trim().is_empty()
    });
    let nested = body
        .lines()
        .any(|line| ["```", "~~~"].iter().any(|fence| line.trim_start().starts_with(fence)));
    if tagged && closed && !nested { body } else { answer }
}

/// Splices the elements of a parsed answer in order from `at`, each on `page_num` inside the region's box and
/// nested at `depth` (the slot), with its tables inserted into the document's at `table_at`, so `tables` stays in page order;
/// the `Table` elements after them are renumbered. A heading in the answer becomes a paragraph: a region is a part
/// of one page, never a section of the document. Returns the index of the first element.
fn splice_parsed_answer(
    document: &mut InternalDocument,
    (at, depth): (usize, u16),
    page_num: u32,
    hint: &LayoutHint,
    table_at: usize,
    answer: InternalDocument,
) -> usize {
    let region_box = BoundingBox {
        x0: f64::from(hint.left),
        y0: f64::from(hint.bottom),
        x1: f64::from(hint.right),
        y1: f64::from(hint.top),
    };
    let table_at = table_at.min(document.tables.len());
    let table_base = table_at as u32;
    let inserted = answer.tables.len() as u32;
    for element in &mut document.elements {
        if let ElementKind::Table { table_index } = &mut element.kind
            && *table_index >= table_base
        {
            *table_index += inserted;
        }
    }
    document.tables.splice(
        table_at..table_at,
        answer.tables.into_iter().map(|mut table| {
            table.page_number = page_num;
            table.bounding_box = Some(region_box);
            table
        }),
    );
    for uri in answer.uris {
        document.push_uri(uri);
    }
    document.uris_dropped += answer.uris_dropped;
    let mut first = None;
    let mut next = at;
    for mut element in answer.elements {
        match &mut element.kind {
            ElementKind::Table { table_index } => *table_index += table_base,
            kind @ (ElementKind::Heading { .. } | ElementKind::Title) => *kind = ElementKind::Paragraph,
            _ => {}
        }
        element.depth += depth;
        element.page = Some(page_num);
        element.bbox = Some(region_box);
        super::assign_unique_element_id(document, &mut element);
        next = match first {
            None => splice_element(document, next, element),
            Some(_) => {
                insert_element(document, next + 1, element);
                next + 1
            }
        };
        first.get_or_insert(next);
    }
    debug_assert!(first.is_some(), "a parsed answer holds at least its table");
    let first = first.unwrap_or(at);
    let base = first as u32;
    for relationship in answer.relationships {
        document.push_relationship(Relationship {
            source: relationship.source + base,
            target: match relationship.target {
                RelationshipTarget::Index(target) => RelationshipTarget::Index(target + base),
                key @ RelationshipTarget::Key(_) => key,
            },
            kind: relationship.kind,
        });
    }
    first
}

/// Folds a Mathematical Alphanumeric Symbol (U+1D400..U+1D7FF), which math fonts put in the text
/// layer for bold, italic and other styled letters, to its plain form: a Latin letter or digit to
/// ASCII, a dotless i or j to `i` or `j`, and a Greek letter, nabla or partial to the unstyled one.
#[cfg(feature = "formula-recognition")]
fn fold_math_alphanumeric(c: char) -> char {
    let code = c as u32;
    match code {
        0x1D400..=0x1D6A3 => {
            let offset = ((code - 0x1D400) % 52) as u8;
            if offset < 26 {
                (b'A' + offset) as char
            } else {
                (b'a' + offset - 26) as char
            }
        }
        0x1D6A4 => 'i',
        0x1D6A5 => 'j',
        0x1D6A8..=0x1D7C9 => fold_math_greek((code - 0x1D6A8) % 58),
        0x1D7CE..=0x1D7FF => (b'0' + ((code - 0x1D7CE) % 10) as u8) as char,
        _ => c,
    }
}

/// The plain character at `offset` in one style's run of 58 math Greek symbols, which follows the
/// Greek block's order with the symbol forms of epsilon, theta, kappa, phi, rho and pi at its end.
#[cfg(feature = "formula-recognition")]
fn fold_math_greek(offset: u32) -> char {
    let code = match offset {
        0..=16 => 0x391 + offset,
        17 => 0x3F4,
        18..=24 => 0x3A3 + offset - 18,
        25 => 0x2207,
        26..=50 => 0x3B1 + offset - 26,
        51 => 0x2202,
        _ => [0x3F5, 0x3D1, 0x3F0, 0x3D5, 0x3F1, 0x3D6][(offset - 52) as usize],
    };
    char::from_u32(code).unwrap_or('\u{FFFD}')
}

/// The Greek letter a LaTeX command names, a `var` form as its plain letter, so both epsilon
/// glyphs, `\epsilon` and `\varepsilon` are one atom whichever a font or a model writes.
#[cfg(feature = "formula-recognition")]
fn greek_letter(name: &str) -> Option<char> {
    let name = name.strip_prefix("var").unwrap_or(name);
    ('\u{391}'..='\u{3f5}').find(|&c| greek_command(c) == Some(name))
}

/// A letter or digit as the atom it counts as: lowercased, then a Greek letter as its plain form
/// ([`greek_letter`]), so a capital and its small letter, and both forms of a letter, are one atom.
#[cfg(feature = "formula-recognition")]
fn formula_atom(c: char) -> char {
    let c = c.to_lowercase().next().unwrap_or(c);
    greek_command(c).and_then(greek_letter).unwrap_or(c)
}

/// The `{...}` group at the front of `chars`, nested groups included, consumed; empty when there
/// is none.
#[cfg(feature = "formula-recognition")]
fn take_group(chars: &mut std::iter::Peekable<impl Iterator<Item = char>>) -> String {
    if chars.next_if_eq(&'{').is_none() {
        return String::new();
    }
    let (mut depth, mut escaped) = (0usize, false);
    chars
        .by_ref()
        .take_while(|&c| match c {
            _ if escaped => {
                escaped = false;
                true
            }
            '\\' => {
                escaped = true;
                true
            }
            '{' => {
                depth += 1;
                true
            }
            '}' if depth == 0 => false,
            '}' => {
                depth -= 1;
                true
            }
            _ => true,
        })
        .collect()
}

/// Consumes up to and including the first `closer`.
#[cfg(feature = "formula-recognition")]
fn skip_past(chars: &mut std::iter::Peekable<impl Iterator<Item = char>>, closer: char) {
    for skipped in chars.by_ref() {
        if skipped == closer {
            break;
        }
    }
}

/// Environments whose `\begin` takes a column or count argument after the name.
#[cfg(feature = "formula-recognition")]
const ENVIRONMENTS_WITH_SPEC: &[&str] = &["array", "subarray", "tabular", "alignat", "alignedat"];

/// Consumes what follows `\begin` or `\end`: the environment name and, for an environment that
/// takes one, its column spec (`\begin{array}{cc}`), which are markup. A group after any other
/// environment (`\begin{matrix}{x}`) is content.
#[cfg(feature = "formula-recognition")]
fn skip_environment_head(chars: &mut std::iter::Peekable<impl Iterator<Item = char>>, begins: bool) {
    let environment = take_group(chars);
    if !begins {
        return;
    }
    if chars.next_if_eq(&'[').is_some() {
        skip_past(chars, ']');
    }
    if ENVIRONMENTS_WITH_SPEC.contains(&environment.trim_end_matches('*')) {
        take_group(chars);
    }
}

/// Letters (lowercased) and digits of `text`, in any script, after dropping LaTeX command names
/// (`\frac`, `\mathbf`) so markup does not count as content. A Greek letter counts however it is
/// written ([`formula_atom`]), so an answer in commands is compared with a text layer of letters.
#[cfg(feature = "formula-recognition")]
fn formula_atoms(text: &str) -> ahash::AHashMap<char, usize> {
    let mut counts = ahash::AHashMap::new();
    let mut count = |c: char| *counts.entry(formula_atom(c)).or_insert(0) += 1;
    let mut chars = text.chars().map(fold_math_alphanumeric).peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let mut name = String::new();
            while let Some(next) = chars.next_if(char::is_ascii_alphabetic) {
                name.push(next);
            }
            if name == "begin" || name == "end" {
                skip_environment_head(&mut chars, name == "begin");
            } else if let Some(letter) = greek_letter(&name) {
                count(letter);
            }
            continue;
        }
        // Every script counts, not only ASCII: a VLM that reads Latin as Greek or Cyrillic, or
        // loops on one symbol, must not pass on the digits it kept.
        if c.is_alphanumeric() {
            count(c);
        }
    }
    counts
}

/// The formula answer check: the share of the answer's letters and digits, as a multiset, that the
/// region's text layer also has. `None` when the text layer has none to compare with (a formula
/// drawn as vector art), so the answer cannot be checked.
#[cfg(feature = "formula-recognition")]
pub(crate) fn text_layer_share(answer: &str, text_layer: &str) -> Option<f32> {
    let native = formula_atoms(text_layer);
    if native.is_empty() {
        return None;
    }
    let answer = formula_atoms(answer);
    let total: usize = answer.values().sum();
    if total == 0 {
        return Some(0.0);
    }
    let matched: usize = answer
        .iter()
        .map(|(c, n)| (*n).min(native.get(c).copied().unwrap_or(0)))
        .sum();
    Some(matched as f32 / total as f32)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod client_tests;
#[cfg(test)]
mod parsed_table_tests;
#[cfg(test)]
mod replace_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod preservation_tests;

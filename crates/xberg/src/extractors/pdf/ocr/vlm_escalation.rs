//! Per-document cap on the pages automatic VLM escalation may send to a provider.

use std::borrow::Cow;
use std::ops::Range;

use crate::core::config::ExtractionConfig;
pub(crate) use crate::extractors::security::VlmEscalationBudget;

/// Backend name of the provider-backed VLM pipeline stage.
const VLM_BACKEND: &str = "vlm";

/// Name a test registers its counting provider stand-in under, so it never replaces the built-in
/// `vlm` backend that other tests run against.
#[cfg(test)]
pub(super) const TEST_VLM_BACKEND: &str = "vlm-escalation-test-provider";

fn is_provider_vlm(backend: &str) -> bool {
    #[cfg(test)]
    if backend == TEST_VLM_BACKEND {
        return true;
    }
    backend == VLM_BACKEND
}

/// `config` carrying a fresh escalation budget for one document when `ocr.vlm_escalation_max_pages`
/// is set, and none otherwise.
///
/// Each document's extractor installs its own budget, replacing one inherited from a container's
/// config, so an embedded document's page numbers never take its container's slots.
pub(crate) fn with_document_vlm_escalation_budget(config: &ExtractionConfig) -> Cow<'_, ExtractionConfig> {
    let limit = config.ocr.as_ref().and_then(|ocr| ocr.vlm_escalation_max_pages);
    if limit.is_none() && config.runtime.vlm_escalation_budget.is_none() {
        return Cow::Borrowed(config);
    }
    let mut scoped = config.clone();
    scoped.runtime.vlm_escalation_budget = limit.map(|limit| std::sync::Arc::new(VlmEscalationBudget::new(limit)));
    Cow::Owned(scoped)
}

/// Whether the available stage at `stage_position` is the first stage the pipeline requested.
///
/// Availability filtering drops unregistered backends, so a later stage can sit at position 0 of
/// the available list; it is still an escalation, which the requested order decides.
pub(super) fn is_first_requested(stage_position: usize, backend: &str, first_requested: Option<&str>) -> bool {
    stage_position == 0 && first_requested == Some(backend)
}

/// Admits a pipeline stage that reads the zero-based document `pages`, or returns the warning of
/// its refusal.
///
/// Only a provider VLM stage that is not the first requested stage is an escalation; the first
/// requested stage, any other backend, and a run without a budget are never limited, and `pages`
/// is then not evaluated. A run that reads several pages in one call is admitted only when all of
/// them fit, since such a call cannot send a subset; a run whose pages are unknown (`None`) is
/// refused.
pub(super) fn admit_stage(
    budget: Option<&VlmEscalationBudget>,
    first_requested: bool,
    backend: &str,
    pages: impl FnOnce() -> Option<Range<usize>>,
) -> Result<(), String> {
    let Some(budget) = budget.filter(|_| !first_requested && is_provider_vlm(backend)) else {
        return Ok(());
    };
    let limit = budget.limit();
    match pages().map(|pages| budget.document_pages(pages)) {
        Some(pages) if budget.try_admit_all(pages.clone()) => Ok(()),
        Some(pages) if pages.len() == 1 => Err(format!(
            "VLM escalation skipped for page {}: the per-document limit of {limit} pages was reached.",
            pages.start + 1
        )),
        Some(pages) => Err(format!(
            "VLM escalation skipped for pages {}-{}: reading them in one call would exceed the per-document \
             limit of {limit} pages.",
            pages.start + 1,
            pages.end
        )),
        None => Err(format!(
            "VLM escalation skipped: the pages of this OCR run could not be counted against the per-document \
             limit of {limit} pages."
        )),
    }
}

/// `config` for the zero-based `frame` of a multi-frame image: the document's escalation budget seen from
/// that frame, so the frame takes its own slot instead of page one's.
#[cfg(any(test, feature = "ocr"))]
pub(crate) fn for_frame(config: &ExtractionConfig, frame: usize) -> Cow<'_, ExtractionConfig> {
    let Some(budget) = config.runtime.vlm_escalation_budget.as_deref() else {
        return Cow::Borrowed(config);
    };
    let mut scoped = config.clone();
    scoped.runtime.vlm_escalation_budget = Some(std::sync::Arc::new(budget.starting_at(frame)));
    Cow::Owned(scoped)
}

/// Apply the same primary-stage decision to regions as to the document OCR pipeline.
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(crate) fn region_budget(config: &ExtractionConfig) -> Option<&VlmEscalationBudget> {
    let budget = config.runtime.vlm_escalation_budget.as_deref()?;
    let ocr = config.ocr.as_ref()?;
    let escalates = if let Some(pipeline) = ocr.pipeline.as_ref() {
        // ~keep The pipeline sorts by descending priority and keeps declaration order on ties.
        pipeline
            .stages
            .iter()
            .rev()
            .max_by_key(|stage| stage.priority)
            .is_none_or(|first| !is_provider_vlm(&first.backend))
    } else {
        matches!(
            ocr.vlm_fallback,
            crate::core::config::VlmFallbackPolicy::OnLowQuality { .. }
        ) && !is_provider_vlm(&ocr.backend)
    };
    escalates.then_some(budget)
}

/// The processing warning for the layout-region VLM reads refused on zero-based `pages`.
#[cfg(all(feature = "liter-llm", feature = "layout-detection"))]
pub(crate) fn region_refusal_warning(pages: &[usize], limit: usize) -> Option<crate::types::ProcessingWarning> {
    if pages.is_empty() {
        return None;
    }
    let listed = pages
        .iter()
        .map(|page| (page + 1).to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Some(crate::types::ProcessingWarning {
        source: Cow::Borrowed("ocr_pipeline"),
        message: Cow::Owned(format!(
            "VLM region extraction skipped for pages {listed}: the per-document limit of {limit} pages was \
             reached; their native content is kept."
        )),
    })
}

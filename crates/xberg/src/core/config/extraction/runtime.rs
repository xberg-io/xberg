//! Engine state carried alongside an [`ExtractionConfig`](super::ExtractionConfig).

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use super::super::render_admission::RenderAdmissionHook;
use crate::cancellation::CancellationToken;
use crate::core::diagnostics::RenderWarnings;
use crate::plugins::set::PluginSet;
use crate::security::{ArchiveBudget, OcrCallBudget, VlmEscalationBudget};

/// Runtime state of one extraction, carried in [`ExtractionConfig::runtime`](super::ExtractionConfig::runtime).
///
/// The engine writes it into its own copy of the configuration; it is not configuration, so it is
/// never serialized and does not appear in language bindings. Callers pass per-call handles through
/// [`ExtractOptions`](crate::cancellation::ExtractOptions).
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
// The readers are feature-gated, so a narrow build writes some of these fields and reads none. ~keep
#[allow(dead_code)]
pub struct ExtractionRuntime {
    pub(crate) cancel_token: Option<CancellationToken>,
    /// The thread budget of this call, from [`ExtractOptions::max_threads`](crate::cancellation::ExtractOptions::max_threads)
    /// or the engine's default; a batch divides it between its items.
    pub(crate) max_threads: Option<usize>,
    /// Layout-region OCR reads left for the page in hand.
    pub(crate) pdf_region_ocr_calls: Option<Arc<AtomicUsize>>,
    /// Work budget shared by every level of a nested archive extraction, installed by the
    /// outermost archive extractor and inherited through the config each child is extracted
    /// with, so `security_limits` bound the whole recursion rather than each container.
    pub(crate) archive_budget: Option<Arc<ArchiveBudget>>,
    /// The current archive member's embedded-image OCR override.
    pub(crate) archive_member_image_ocr_override: Option<bool>,
    /// Page allowance of automatic VLM escalation for one document, installed by the PDF and
    /// image extractors from `ocr.vlm_escalation_max_pages` and inherited through the config
    /// each OCR pass, retry and layout-region read of the document runs with.
    pub(crate) vlm_escalation_budget: Option<Arc<VlmEscalationBudget>>,
    /// Optional OCR reads left per page of one document, installed by the PDF and image
    /// extractors and stamped on the config of each page's reads.
    pub(crate) ocr_call_budget: Option<OcrCallBudget>,
    /// The hook of [`ExtractOptions::render_admission_hook`](crate::cancellation::ExtractOptions::render_admission_hook).
    pub(crate) render_admission_hook: Option<RenderAdmissionHook>,
    /// Filename of the input, from `ExtractInput::filename` or a downloaded document, so
    /// extractors can detect a language by extension when the content is inconclusive.
    pub(crate) source_name: Option<String>,
    /// The plugins of an engine that does not use the default set. It travels here rather than in
    /// a task-local because the config crosses spawned tasks and worker pools.
    pub(crate) plugins: Option<Arc<PluginSet>>,
    /// Where the page renders of one document report what they could not draw, installed by the
    /// PDF extractor, which adds the warnings to the document it returns.
    pub(crate) render_warnings: Option<Arc<RenderWarnings>>,
    /// The render work that OCR may spend on the pages with much more drawn than typed text, installed by
    /// the PDF extractor. Without it no such page is added.
    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    pub(crate) added_page_work: Option<Arc<crate::pdf::native::added_page_work::AddedPageWork>>,
    /// The PDF the native read parsed, installed by the PDF extractor for the probes and renderers
    /// that would otherwise parse the same buffer again.
    #[cfg(all(
        feature = "pdf",
        any(feature = "ocr", feature = "ocr-pipeline", feature = "layout-detection")
    ))]
    pub(crate) native_document: Option<Arc<xberg_native_pdf::PdfDocument>>,
}

impl ExtractionRuntime {
    /// Report the warnings of a page render to the document being extracted.
    #[cfg(pdf_ocr)]
    pub(crate) fn record_render_warnings(&self, warnings: Vec<crate::types::ProcessingWarning>) {
        if let Some(sink) = &self.render_warnings {
            sink.extend(warnings);
        }
    }

    /// Set the token on a configuration handed directly to a plugin's `extract_content`, which
    /// takes no [`ExtractOptions`](crate::cancellation::ExtractOptions).
    #[doc(hidden)]
    pub fn set_cancel_token(&mut self, token: CancellationToken) {
        self.cancel_token = Some(token);
    }

    #[cfg(test)]
    pub(crate) fn with_token(token: CancellationToken) -> Self {
        Self {
            cancel_token: Some(token),
            ..Default::default()
        }
    }
}

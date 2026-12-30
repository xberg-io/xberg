use super::{
    PipelineXObjectRecoveryOutcome, attach_ocr_fallback_warnings, attach_ocr_pipeline_stage_warnings,
    merge_ocr_page_failures, plain_budget_recovery_list_document,
};
use crate::core::config::ExtractionConfig;
use crate::types::internal::InternalDocument;

/// The document selected for a whole-document embedded-image recovery.
pub(super) struct DocumentRecoveryPlan {
    recovery: PipelineXObjectRecoveryOutcome,
    document: Option<InternalDocument>,
}

impl DocumentRecoveryPlan {
    pub(super) fn plan(recovery: PipelineXObjectRecoveryOutcome, config: &ExtractionConfig, allow_plain: bool) -> Self {
        let document = recovery.recovered_document().or_else(|| {
            allow_plain
                .then(|| plain_budget_recovery_list_document(&recovery, config))
                .flatten()
        });
        Self { recovery, document }
    }

    pub(super) fn apply(
        mut self,
        unavailable_backends: &[String],
        stage_failures: &[(String, crate::XbergError)],
        escalation_skips: &[String],
    ) -> (PipelineXObjectRecoveryOutcome, Option<InternalDocument>) {
        let document = attach_ocr_pipeline_stage_warnings(
            self.document,
            &self.recovery.text,
            unavailable_backends,
            stage_failures,
            escalation_skips,
        );
        let mut document = attach_ocr_fallback_warnings(
            document,
            &self.recovery.text,
            std::mem::take(&mut self.recovery.warnings),
        );
        if let Some(document) = document.as_mut() {
            merge_ocr_page_failures(
                &mut document.ocr_page_failures,
                std::mem::take(&mut self.recovery.page_failures),
            );
        }
        (self.recovery, document)
    }
}

use std::borrow::Cow;

use super::backend_failure;
use crate::types::{ExtractedDocument, OcrPageFailure, ProcessingWarning};

pub(super) struct Page<'a> {
    pub(super) index: usize,
    pub(super) number: u32,
    pub(super) read: &'a ExtractedDocument,
    pub(super) backend_error: Option<(crate::XbergError, String)>,
    pub(super) recovered_xobject_payload: bool,
    pub(super) xobject_retry_ran_empty: bool,
}

pub(super) struct State<'a> {
    pub(super) backend_additional_metadata: &'a mut Option<ahash::AHashMap<Cow<'static, str>, serde_json::Value>>,
    pub(super) confidence_sum: &'a mut f64,
    pub(super) confidence_count: &'a mut usize,
    pub(super) empty_xobject_retries: &'a mut Vec<u32>,
    pub(super) pending_failure_warnings: &'a mut Vec<(usize, bool, ProcessingWarning)>,
    pub(super) failures: &'a mut Vec<OcrPageFailure>,
    pub(super) backend_errors: &'a mut Vec<crate::XbergError>,
}

pub(super) fn account(page: Page<'_>, state: State<'_>) {
    // Read after embedded-image fallback, which drops the metadata of a read it replaces. ~keep
    // #1575: capture once, from the first page that has any. A single representative page is the
    // right granularity for backend-specific metadata.
    if state.backend_additional_metadata.is_none() && !page.read.metadata.additional.is_empty() {
        *state.backend_additional_metadata = Some(page.read.metadata.additional.clone());
    }
    if let Some(confidence) = page
        .read
        .metadata
        .additional
        .get("mean_text_conf")
        .and_then(|value| value.as_i64())
    {
        *state.confidence_sum += confidence as f64;
        *state.confidence_count += 1;
    }

    // A backend failure is recorded after fallback gets a chance to recover the page.
    if let Some((backend_error, error)) = page.backend_error {
        let report = backend_failure::report(
            page.number,
            error,
            &page.read.content,
            page.recovered_xobject_payload,
            page.xobject_retry_ran_empty,
        );
        if report.empty_xobject_retry {
            state.empty_xobject_retries.push(page.number);
        }
        state
            .pending_failure_warnings
            .push((page.index, report.failure.recovered, report.warning));
        state.failures.push(report.failure);
        state.backend_errors.push(backend_error);
    }
}

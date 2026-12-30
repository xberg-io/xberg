use std::borrow::Cow;

use crate::types::{OcrPageFailure, ProcessingWarning};

use super::super::super::unread_page_failure_message;

pub(super) struct BackendFailureReport {
    pub(super) warning: ProcessingWarning,
    pub(super) failure: OcrPageFailure,
    pub(super) empty_xobject_retry: bool,
}

pub(super) fn report(
    page: u32,
    error: String,
    selected_text: &str,
    recovered_xobject_payload: bool,
    xobject_retry_ran_empty: bool,
) -> BackendFailureReport {
    let has_text = !selected_text.trim().is_empty();
    let recovered = has_text || recovered_xobject_payload;
    let message = if recovered {
        let recovered_kind = if has_text { "text" } else { "content" };
        format!(
            "OCR of page {page} failed ({error}); its {recovered_kind} was recovered from the page's \
             embedded image XObjects instead."
        )
    } else {
        unread_page_failure_message(page, &error, xobject_retry_ran_empty)
    };
    BackendFailureReport {
        warning: ProcessingWarning {
            source: Cow::Borrowed("ocr"),
            message: Cow::Owned(message),
        },
        failure: OcrPageFailure { page, error, recovered },
        empty_xobject_retry: !recovered && xobject_retry_ran_empty,
    }
}

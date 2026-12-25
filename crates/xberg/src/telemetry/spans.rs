//! Span helpers for xberg telemetry.
//!
//! Provides functions to create properly-attributed tracing spans using
//! the semantic conventions defined in [`super::conventions`].

use super::conventions;
use crate::core::config::remote_errors::public_error_message;

/// Record an error on the current span using semantic conventions.
///
/// Sets `otel.status_code = "ERROR"`, `xberg.error.type`, and `error.message`. The type is
/// [`crate::XbergError::error_type`]; the message is the one the REST API reports, without
/// server filesystem paths.
pub(crate) fn record_error_on_current_span(error: &crate::XbergError) {
    let span = tracing::Span::current();
    span.record(conventions::OTEL_STATUS_CODE, "ERROR");
    span.record(conventions::ERROR_TYPE, error.error_type());
    span.record(
        conventions::ERROR_MESSAGE,
        public_error_message(error, &error.to_string()),
    );
}

/// Record extraction success on the current span.
pub(crate) fn record_success_on_current_span() {
    let span = tracing::Span::current();
    span.record(conventions::OTEL_STATUS_CODE, "OK");
}

/// Sanitize a file path to return only the filename.
///
/// Prevents PII (personally identifiable information) from appearing in
/// traces by only recording filenames instead of full paths.
pub(crate) fn sanitize_path(path: &std::path::Path) -> String {
    conventions::sanitize_filename(path).to_owned()
}

/// Create an extractor-level span with semantic convention fields.
///
/// Returns a `tracing::Span` with all `xberg.extractor.*` and
/// `xberg.document.*` fields pre-allocated (set to `Empty` for
/// lazy recording).
pub(crate) fn extractor_span(extractor_name: &str, mime_type: &str, size_bytes: usize) -> tracing::Span {
    tracing::info_span!(
        "xberg.extract",
        { conventions::EXTRACTOR_NAME } = extractor_name,
        { conventions::DOCUMENT_MIME_TYPE } = mime_type,
        { conventions::DOCUMENT_SIZE_BYTES } = size_bytes,
        { conventions::OTEL_STATUS_CODE } = tracing::field::Empty,
        { conventions::ERROR_TYPE } = tracing::field::Empty,
        { conventions::ERROR_MESSAGE } = tracing::field::Empty,
    )
}

/// Create a pipeline stage span.
pub(crate) fn pipeline_stage_span(stage: &str) -> tracing::Span {
    tracing::info_span!("xberg.pipeline", { conventions::PIPELINE_STAGE } = stage,)
}

/// Create the pipeline span for the core extraction stage.
///
/// Emits the same `xberg.pipeline` span as [`pipeline_stage_span`] with
/// `xberg.pipeline.stage = "extraction"`, plus the name and priority of the
/// extractor that the registry selected for this document. It is the parent of
/// the extractor's own `xberg.extract` span.
pub(crate) fn extraction_stage_span(extractor_name: &str, extractor_priority: i32) -> tracing::Span {
    tracing::info_span!(
        "xberg.pipeline",
        { conventions::PIPELINE_STAGE } = conventions::stages::EXTRACTION,
        { conventions::EXTRACTOR_NAME } = extractor_name,
        { conventions::EXTRACTOR_PRIORITY } = extractor_priority,
    )
}

/// Create the span covering an entire batch extraction request.
pub(crate) fn batch_span(batch_size: usize) -> tracing::Span {
    tracing::info_span!(
        "xberg.batch",
        { conventions::OPERATION } = conventions::operations::BATCH_EXTRACT,
        { conventions::BATCH_SIZE } = batch_size,
    )
}

/// Create the span covering a single item within a batch extraction.
///
/// This is the only span that can carry [`conventions::BATCH_INDEX`], which is
/// defined per item rather than per batch.
pub(crate) fn batch_item_span(batch_index: usize) -> tracing::Span {
    tracing::debug_span!(
        "xberg.batch.item",
        { conventions::OPERATION } = conventions::operations::BATCH_EXTRACT,
        { conventions::BATCH_INDEX } = batch_index,
    )
}

/// Create a pipeline processor span.
pub(crate) fn pipeline_processor_span(stage: &str, processor_name: &str) -> tracing::Span {
    tracing::debug_span!(
        "xberg.pipeline.processor",
        { conventions::PIPELINE_STAGE } = stage,
        { conventions::PIPELINE_PROCESSOR_NAME } = processor_name,
    )
}

/// Create an OCR operation span.
#[cfg(feature = "ocr")]
pub(crate) fn ocr_span(backend: &str, language: &str) -> tracing::Span {
    tracing::info_span!(
        "xberg.ocr",
        { conventions::OCR_BACKEND } = backend,
        { conventions::OCR_LANGUAGE } = language,
    )
}

/// Create a model inference span.
#[cfg(layout_detection)]
pub(crate) fn model_inference_span(model_name: &str) -> tracing::Span {
    tracing::info_span!(
        "xberg.model.inference",
        { conventions::MODEL_NAME } = model_name,
        { conventions::MODEL_INFERENCE_MS } = tracing::field::Empty,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tracing::field::Empty;
    use tracing_subscriber::layer::{Context, SubscriberExt};

    #[derive(Clone, Default)]
    struct Recorded(Arc<Mutex<BTreeMap<&'static str, String>>>);

    impl tracing::field::Visit for Recorded {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.lock().unwrap().insert(field.name(), value.to_owned());
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.lock().unwrap().insert(field.name(), format!("{value:?}"));
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Recorded {
        fn on_record(&self, _: &tracing::span::Id, values: &tracing::span::Record<'_>, _: Context<'_, S>) {
            values.record(&mut self.clone());
        }
    }

    fn error_fields(error: &crate::XbergError) -> BTreeMap<&'static str, String> {
        let recorded = Recorded::default();
        let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(recorded.clone()));
        let span = tracing::info_span!(
            "error_fields",
            { conventions::OTEL_STATUS_CODE } = Empty,
            { conventions::ERROR_TYPE } = Empty,
            { conventions::ERROR_MESSAGE } = Empty,
        );
        span.in_scope(|| record_error_on_current_span(error));
        recorded.0.lock().unwrap().clone()
    }

    #[test]
    fn should_record_the_error_type_and_a_message_without_server_paths() {
        let fields = error_fields(&crate::XbergError::parsing(
            "cannot open /srv/data/report.pdf: truncated",
        ));

        assert_eq!(fields[conventions::OTEL_STATUS_CODE], "ERROR");
        assert_eq!(fields[conventions::ERROR_TYPE], "parsing");
        assert_eq!(
            fields[conventions::ERROR_MESSAGE],
            "Parsing error: cannot open <path>: truncated"
        );
    }

    #[test]
    fn should_record_the_fixed_message_for_a_filesystem_error() {
        let error = crate::XbergError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file: /srv/my data/report.pdf",
        ));

        let fields = error_fields(&error);

        assert_eq!(fields[conventions::ERROR_TYPE], "io");
        assert_eq!(fields[conventions::ERROR_MESSAGE], "IO error: file not found");
    }
}

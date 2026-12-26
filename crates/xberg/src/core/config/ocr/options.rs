//! The closed set of `backend_options` keys each built-in OCR backend reads.
//!
//! A registered backend that is not built in receives its options unparsed.

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::OcrCallContext;
use crate::error::XbergError;

// ~keep serde's `flatten` does not combine with `deny_unknown_fields`, so every struct declares
// `use_cache` and `source_dpi` itself: a caller may state them for any backend.
macro_rules! backend_options {
    ($(#[$meta:meta])* $name:ident { $($(#[$field_meta:meta])* $field:ident: $kind:ty),* $(,)? }) => {
        $(#[$meta])*
        // Every field is declared so that serde accepts and type-checks it, also in builds
        // and for keys that no code reads back.
        #[allow(dead_code)]
        #[derive(Debug, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub(crate) struct $name {
            pub(crate) use_cache: Option<bool>,
            pub(crate) source_dpi: Option<f64>,
            $($(#[$field_meta])* pub(crate) $field: Option<$kind>,)*
        }
    };
}

backend_options!(TesseractOptions {
    source_region_reconciliation: bool,
    source_region_recovery: bool,
    source_region_max_calls: u64,
});

backend_options!(PaddleOptions {
    deskew: bool,
    paddle_ruled_punctuation: bool,
    paddle_ruled_row_recovery: bool,
    paddle_ruled_word_recovery: bool,
});

// The four sections stay JSON here: Sceptre's own types parse them, in builds that have them.
backend_options!(SceptreOptions {
    deskew: bool,
    detection: serde_json::Value,
    recognition: serde_json::Value,
    concurrency: serde_json::Value,
    model: serde_json::Value,
});

backend_options!(VlmOptions {});

backend_options!(
    /// The keys the image and PDF routes read from the top-level options beside a pipeline.
    DocumentOptions {
        source_region_max_calls: u64,
    }
);

// ~keep The PDF layout route writes this for the backend about to read, whether or not it reads it,
// also for a config with no OCR section, so no fact in the call context marks its copy.
const CHART_UNDERSTANDING_OPTION: &str = "enable_chart_understanding";

/// [`parse_backend_options`] for options a caller stated, which cannot hold the layout route's
/// chart flag.
pub(crate) fn parse_caller_options<T>(
    backend: &str,
    options: Option<&serde_json::Value>,
    call_context: OcrCallContext,
) -> Result<T, XbergError>
where
    T: DeserializeOwned + Default,
{
    if options.is_some_and(|options| options.get(CHART_UNDERSTANDING_OPTION).is_some()) {
        return Err(XbergError::validation(format!(
            "invalid {backend} backend_options: unknown field `{CHART_UNDERSTANDING_OPTION}`"
        )));
    }
    parse_backend_options(backend, options, call_context)
}

/// Parse the `backend_options` of the built-in `backend`, naming an unknown or wrongly typed
/// key in the error.
///
/// The page number and rotation are left out when the route recorded them in the call context: a
/// registered backend receives them as options and may hand its config on to a built-in one.
/// The layout route's chart flag is always left out; [`parse_caller_options`] refuses a caller's
/// own copy when the config is validated.
pub(crate) fn parse_backend_options<T>(
    backend: &str,
    options: Option<&serde_json::Value>,
    call_context: OcrCallContext,
) -> Result<T, XbergError>
where
    T: DeserializeOwned + Default,
{
    let value = match options {
        None | Some(serde_json::Value::Null) => return Ok(T::default()),
        Some(value) => value,
    };
    let Some(fields) = value.as_object() else {
        return Err(XbergError::validation(format!(
            "invalid {backend} backend_options: expected a JSON object"
        )));
    };
    let mut fields = fields.clone();
    if call_context.page_number.is_some() {
        fields.remove(super::PAGE_NUMBER_BACKEND_OPTION);
    }
    if call_context.page_rotation_degrees.is_some() {
        fields.remove(super::PAGE_ROTATION_DEGREES_BACKEND_OPTION);
    }
    fields.remove(CHART_UNDERSTANDING_OPTION);
    T::deserialize(serde_json::Value::Object(fields))
        .map_err(|error| XbergError::validation(format!("invalid {backend} backend_options: {error}")))
}

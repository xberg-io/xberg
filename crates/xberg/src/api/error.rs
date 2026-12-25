//! API error handling.

use axum::{
    Json,
    body::to_bytes,
    extract::{FromRequest, Multipart, Request, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::de::DeserializeOwned;

use crate::core::config::ExtractionErrorType;
use crate::core::config::remote_errors::public_error_message;
use crate::error::{ApiStatusCategory, ErrorKind, XbergError};

use super::types::{ErrorCode, ErrorResponse};

/// HTTP 499 "client closed request", the nginx convention for a caller that cancelled mid-request.
const CLIENT_CLOSED_REQUEST: StatusCode = match StatusCode::from_u16(499) {
    Ok(status) => status,
    Err(_) => panic!("499 is a valid HTTP status code"),
};

/// The message of a response for a panic. The panic text is not sent: it can quote the document.
pub(crate) const INTERNAL_PANIC_MESSAGE: &str = "internal server error";

/// Whether `message` is, or wraps, the text of an error for a contained panic.
fn reports_contained_panic(message: &str) -> bool {
    message.contains(XbergError::CONTAINED_PANIC_PREFIX)
}

/// Give each per-input error of a contained panic the code and fixed message of a panic response,
/// logging the original.
pub(crate) fn hide_contained_panics(errors: &mut [crate::core::config::ExtractionErrorItem]) {
    for item in errors.iter_mut().filter(|item| reports_contained_panic(&item.message)) {
        tracing::error!(
            index = item.index,
            error_type = %item.error_type,
            error = %item.message,
            "Extraction input failed"
        );
        // Per-input errors number error kinds only, and a panic is of no other kind. ~keep
        item.code = ErrorKind::Other.code();
        item.error_type = ExtractionErrorType::InternalPanic;
        item.message = INTERNAL_PANIC_MESSAGE.to_string();
    }
}

/// Custom JSON extractor that returns JSON error responses instead of plain text.
///
/// This wraps axum's `Json` extractor but uses `ApiError` as the rejection type,
/// ensuring that all JSON parsing errors are returned as JSON with proper content type.
///
/// Additionally, this extractor validates that the root JSON value is an object (not an array),
/// which prevents serde from incorrectly deserializing JSON arrays into struct fields.
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(alef, alef(skip))]
pub struct JsonApi<T>(pub T);

impl<T, S> FromRequest<S> for JsonApi<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let (parts, body) = req.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                XbergError::Other("Failed to read request body".to_string()),
            )
        })?;

        if !bytes.is_empty() {
            let trimmed = std::str::from_utf8(&bytes).unwrap_or("").trim_start();
            if trimmed.starts_with('[') {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    XbergError::validation(
                        "Expected JSON object, but received JSON array. \
                         Please wrap your data in an object with appropriate fields.",
                    ),
                ));
            }
        }

        let req = Request::from_parts(parts, axum::body::Body::from(bytes));
        match Json::<T>::from_request(req, state).await {
            Ok(Json(value)) => Ok(JsonApi(value)),
            Err(rejection) => Err(ApiError::from(rejection)),
        }
    }
}

/// Custom Multipart extractor that returns JSON error responses instead of plain text.
///
/// This wraps axum's `Multipart` extractor but uses `ApiError` as the rejection type,
/// ensuring that multipart parsing errors are returned as JSON with proper content type.
pub struct MultipartApi(pub Multipart);

impl<S> FromRequest<S> for MultipartApi
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Multipart::from_request(req, state).await {
            Ok(multipart) => Ok(MultipartApi(multipart)),
            Err(rejection) => Err(ApiError::with_message(
                StatusCode::BAD_REQUEST,
                ErrorCode::InvalidMultipart,
                rejection.body_text(),
            )),
        }
    }
}

/// API-specific error wrapper.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug)]
pub struct ApiError {
    /// HTTP status code
    pub status: StatusCode,
    /// Error response body
    pub body: ErrorResponse,
}

impl ApiError {
    /// Create a new API error.
    ///
    /// The client gets the error kind and its public message: a fixed one for filesystem-backed
    /// errors, otherwise the text with server paths replaced by `<path>`. The full message is
    /// logged for server errors and for client errors whose message changed.
    ///
    /// An error for a contained panic is answered as a panic in a handler is: status 500,
    /// [`ErrorCode::InternalPanic`] and a fixed message.
    pub(crate) fn new(status: StatusCode, error: XbergError) -> Self {
        let error_type = error.error_type();
        let code = ErrorCode::from(error.kind());
        let full_message = error.to_string();
        if reports_contained_panic(&full_message) {
            tracing::error!(error_type, error = %full_message, "API request failed");
            return Self::with_message(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::InternalPanic,
                INTERNAL_PANIC_MESSAGE,
            );
        }
        let message = public_error_message(&error, &full_message);
        if status.is_server_error() {
            tracing::error!(status = status.as_u16(), error_type, error = %full_message, "API request failed");
        } else if message != full_message {
            tracing::warn!(status = status.as_u16(), error_type, error = %full_message, "API request rejected");
        }

        Self::with_message(status, code, message)
    }

    /// An error with a fixed code and message, sent as given: nothing is redacted or logged.
    pub(crate) fn with_message(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            body: ErrorResponse {
                code,
                message: message.into(),
                request_id: None,
            },
        }
    }

    /// Create a validation error (400) for a caller config rejected at the trust boundary.
    ///
    /// Not path-redacted: these messages name config fields, some as JSON pointers such as
    /// `/browser/proxy`, and never carry a server value.
    pub(crate) fn caller_config(message: impl std::fmt::Display) -> Self {
        let error = XbergError::validation(message.to_string());
        Self::with_message(
            StatusCode::BAD_REQUEST,
            ErrorCode::from(error.kind()),
            error.to_string(),
        )
    }

    /// Create a validation error (400).
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn validation(error: XbergError) -> Self {
        Self::new(StatusCode::BAD_REQUEST, error)
    }

    /// Create an unprocessable entity error (422).
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn unprocessable(error: XbergError) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, error)
    }

    /// Create an internal server error (500).
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn internal(error: XbergError) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, error)
    }

    /// Create a client closed request error (499, non-standard).
    ///
    /// The caller cancelled the request before the server finished it.
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn client_closed_request(error: XbergError) -> Self {
        Self::new(CLIENT_CLOSED_REQUEST, error)
    }

    /// Create a not implemented error (501) for a missing optional dependency.
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn not_implemented(error: XbergError) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, error)
    }

    /// Create a gateway timeout error (504) for an extraction that exceeded its time limit.
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn gateway_timeout(error: XbergError) -> Self {
        Self::new(StatusCode::GATEWAY_TIMEOUT, error)
    }

    /// Create a bad gateway error (502).
    ///
    /// Use when an upstream service fails, e.g. a URL fetch or a model download.
    #[cfg_attr(alef, alef(skip))]
    pub(crate) fn bad_gateway(error: XbergError) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(&self.body)).into_response();
        response.extensions_mut().insert(self.body);
        response
    }
}

impl From<XbergError> for ApiError {
    fn from(error: XbergError) -> Self {
        match error.api_status_category() {
            ApiStatusCategory::Validation => Self::validation(error),
            ApiStatusCategory::Unprocessable => Self::unprocessable(error),
            ApiStatusCategory::ClientClosedRequest => Self::client_closed_request(error),
            ApiStatusCategory::NotImplemented => Self::not_implemented(error),
            ApiStatusCategory::GatewayTimeout => Self::gateway_timeout(error),
            ApiStatusCategory::BadGateway => Self::bad_gateway(error),
            ApiStatusCategory::Internal => Self::internal(error),
        }
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        let (status, code, message) = match rejection {
            JsonRejection::JsonDataError(err) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::InvalidJson,
                format!(
                    "Failed to deserialize the JSON body into the target type: {}",
                    err.body_text()
                ),
            ),
            JsonRejection::JsonSyntaxError(err) => (
                StatusCode::BAD_REQUEST,
                ErrorCode::InvalidJson,
                format!("Failed to parse the request body as JSON: {}", err.body_text()),
            ),
            JsonRejection::MissingJsonContentType(_) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ErrorCode::UnsupportedMediaType,
                "Expected request with `Content-Type: application/json`".to_string(),
            ),
            JsonRejection::BytesRejection(err) => (
                StatusCode::BAD_REQUEST,
                ErrorCode::InvalidJson,
                format!("Failed to read request body: {}", err),
            ),
            _ => (
                StatusCode::BAD_REQUEST,
                ErrorCode::InvalidJson,
                "Unknown JSON parsing error".to_string(),
            ),
        };

        Self::with_message(status, code, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_use_bad_request_for_validation_and_unsupported_format_errors() {
        let validation = ApiError::from(XbergError::validation("bad input"));
        let unsupported = ApiError::from(XbergError::UnsupportedFormat("application/unknown".to_string()));

        assert_eq!(validation.status, StatusCode::BAD_REQUEST);
        assert_eq!(validation.body.code, ErrorCode::Validation);

        assert_eq!(unsupported.status, StatusCode::BAD_REQUEST);
        assert_eq!(unsupported.body.code, ErrorCode::UnsupportedFormat);
    }

    #[test]
    fn should_use_unprocessable_entity_for_parsing_and_ocr_errors() {
        let parsing = ApiError::from(XbergError::parsing("corrupt file"));
        let ocr = ApiError::from(XbergError::ocr("ocr failed"));

        assert_eq!(parsing.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(parsing.body.code, ErrorCode::Parsing);

        assert_eq!(ocr.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(ocr.body.code, ErrorCode::Ocr);
    }

    #[test]
    fn should_use_internal_server_error_for_every_other_variant() {
        let io = ApiError::from(XbergError::Io(std::io::Error::other("disk failure")));
        let other = ApiError::from(XbergError::Other("unexpected".to_string()));

        assert_eq!(io.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(io.body.code, ErrorCode::Io);

        assert_eq!(other.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(other.body.code, ErrorCode::Other);
    }

    fn security_error() -> XbergError {
        XbergError::security("zip bomb")
    }

    #[test]
    fn timeout_maps_to_504() {
        let error = ApiError::from(XbergError::Timeout {
            elapsed_ms: 31_000,
            limit_ms: 30_000,
        });
        assert_eq!(error.status, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(error.body.code, ErrorCode::Timeout);
    }

    #[test]
    fn security_maps_to_422() {
        let error = ApiError::from(security_error());
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.body.code, ErrorCode::Security);
    }

    #[test]
    fn cancelled_maps_to_499() {
        let error = ApiError::from(XbergError::Cancelled);
        assert_eq!(error.status.as_u16(), 499);
        assert_eq!(error.body.code, ErrorCode::Cancelled);
    }

    #[test]
    fn missing_dependency_maps_to_501() {
        let error = ApiError::from(XbergError::MissingDependency("tesseract".to_string()));
        assert_eq!(error.status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(error.body.code, ErrorCode::MissingDependency);
    }

    #[test]
    fn network_maps_to_502() {
        let error = ApiError::from(XbergError::Network {
            message: "t".to_string(),
            status: Some(404),
            source: None,
        });
        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
    }

    #[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
    #[test]
    fn all_page_ocr_failure_stays_500() {
        let error = ApiError::from(XbergError::all_page_ocr_failure(
            "all pages failed".to_string(),
            "all pages failed".to_string(),
            XbergError::ocr("backend down"),
        ));
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.body.code, ErrorCode::AllPagesOcrFailed);
    }

    #[test]
    fn a_contained_panic_is_answered_as_an_internal_panic_without_its_message() {
        let panic = XbergError::contained_panic("extractor", &"quoted document text");
        assert_eq!(panic.to_string(), "internal error in extractor: quoted document text");
        let wrapped = XbergError::parsing(format!("page 2: {panic}"));

        for error in [panic, wrapped] {
            let error = ApiError::from(error);
            assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(
                serde_json::to_value(&error.body).expect("the error body serializes"),
                serde_json::json!({"code": "internal_panic", "message": "internal server error"})
            );
        }
    }

    #[test]
    fn per_input_errors_for_a_contained_panic_are_hidden() {
        let item = |index, message: &str| crate::core::config::ExtractionErrorItem {
            index,
            code: 1017,
            error_type: ExtractionErrorType::Other,
            source: "bytes".to_string(),
            message: message.to_string(),
        };
        let mut errors = [
            item(0, "internal error in extractor: quoted document text"),
            item(1, "unexpected"),
        ];

        hide_contained_panics(&mut errors);

        assert_eq!(errors[0].code, 1017);
        assert_eq!(errors[0].error_type, "internal_panic");
        assert_eq!(errors[0].message, "internal server error");
        assert_eq!(errors[1].code, 1017);
        assert_eq!(errors[1].error_type, "other");
        assert_eq!(errors[1].message, "unexpected");
    }

    #[test]
    fn should_serialize_the_error_body_as_code_and_message() {
        let error = ApiError::from(XbergError::validation("t"));

        assert_eq!(
            serde_json::to_value(&error.body).expect("the error body serializes"),
            serde_json::json!({"code": "validation", "message": "Validation error: t"})
        );
    }

    #[test]
    fn should_serialize_every_error_kind_as_its_error_type() {
        let kinds: Vec<_> = (1000..1100).filter_map(ErrorKind::from_code).collect();
        assert_eq!(kinds.len(), 24);

        for kind in kinds {
            assert_eq!(
                serde_json::to_value(ErrorCode::from(kind)).expect("an error code serializes"),
                serde_json::json!(kind.error_type())
            );
        }
    }

    #[test]
    fn should_redact_server_paths_but_keep_error_kind_and_message() {
        let cases = [
            (
                XbergError::parsing("Failed to open /srv/xberg/models/layout.onnx: permission denied"),
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Parsing,
                "Parsing error: Failed to open <path>: permission denied",
                "/srv/xberg/models",
            ),
            (
                XbergError::Io(std::io::Error::other(
                    "cannot read '/home/operator/.cache/xberg/ocr.bin'",
                )),
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Io,
                "IO error: a file could not be read or written",
                "/home/operator",
            ),
            (
                XbergError::ocr("tessdata missing at C:\\xberg\\tessdata."),
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Ocr,
                "OCR error: tessdata missing at <path>.",
                "xberg\\tessdata",
            ),
            (
                XbergError::Other("cache_dir=/var/cache/xberg is full".to_string()),
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Other,
                "cache_dir=<path> is full",
                "/var/cache",
            ),
            (
                XbergError::validation("Cannot read file:///etc/passwd or ~/secrets.txt (\\\\fileserver\\share)"),
                StatusCode::BAD_REQUEST,
                ErrorCode::Validation,
                "Validation error: Cannot read <path> or <path> (<path>)",
                "passwd",
            ),
        ];

        for (error, status, code, message, leaked) in cases {
            let api_error = ApiError::from(error);
            assert_eq!(api_error.status, status, "{message}");
            assert_eq!(api_error.body.code, code, "{message}");
            assert_eq!(api_error.body.message, message);
            assert!(!api_error.body.message.contains(leaked), "{leaked} leaked");
        }
    }

    #[test]
    fn should_give_filesystem_errors_a_fixed_public_message() {
        let cases = [
            (
                XbergError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "File does not exist: \"/srv/my docs/a.pdf\"",
                )),
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Io,
                "IO error: file not found",
            ),
            (
                XbergError::cache("cannot write 'C:\\Program Files\\x\\a.pdf'"),
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Cache,
                "Cache error: the cache could not be read or written",
            ),
        ];

        for (error, status, code, message) in cases {
            let api_error = ApiError::from(error);
            assert_eq!(api_error.status, status);
            assert_eq!(api_error.body.code, code);
            assert_eq!(api_error.body.message, message);
            for fragment in ["srv", "my docs", "a.pdf", "Program", "Files"] {
                assert!(!api_error.body.message.contains(fragment), "{fragment} survived");
            }
        }
    }

    #[test]
    fn should_keep_urls_mime_types_and_whitespace_when_redacting() {
        for message in [
            "Validation error: Local path and file:// URI extraction are disabled for the HTTP API.",
            "Failed to fetch https://example.com/docs/report.pdf: HTTP 404",
            "Unsupported format: application/x-unsupported-format",
            "no paths here",
        ] {
            assert_eq!(crate::core::config::remote_errors::redact_paths(message), message);
        }
        assert_eq!(
            crate::core::config::remote_errors::redact_paths("a  /srv/x\tb\n"),
            "a  <path>\tb\n"
        );
    }

    #[test]
    fn should_keep_json_pointers_in_caller_config_rejections() {
        let message = "Caller extraction config contains forbidden url.crawl setting: \
                       invalid_config: untrusted caller may not set /browser/proxy";

        let api_error = ApiError::caller_config(message.to_string());

        assert_eq!(api_error.status, StatusCode::BAD_REQUEST);
        assert_eq!(api_error.body.code, ErrorCode::Validation);
        assert_eq!(api_error.body.message, format!("Validation error: {message}"));
    }

    #[test]
    fn should_report_every_variant_error_code_via_api_error_new() {
        let cases: [(XbergError, ErrorCode); 18] = [
            (XbergError::validation("t"), ErrorCode::Validation),
            (XbergError::parsing("t"), ErrorCode::Parsing),
            (XbergError::ocr("t"), ErrorCode::Ocr),
            (XbergError::Io(std::io::Error::other("t")), ErrorCode::Io),
            (XbergError::cache("t"), ErrorCode::Cache),
            (XbergError::image_processing("t"), ErrorCode::ImageProcessing),
            (XbergError::serialization("t"), ErrorCode::Serialization),
            (
                XbergError::MissingDependency("t".to_string()),
                ErrorCode::MissingDependency,
            ),
            (
                XbergError::Plugin {
                    message: "t".to_string(),
                    plugin_name: "p".to_string(),
                },
                ErrorCode::Plugin,
            ),
            (XbergError::LockPoisoned("t".to_string()), ErrorCode::LockPoisoned),
            (
                XbergError::UnsupportedFormat("t/mime".to_string()),
                ErrorCode::UnsupportedFormat,
            ),
            (XbergError::embedding("t"), ErrorCode::Embedding),
            (
                XbergError::Timeout {
                    elapsed_ms: 1,
                    limit_ms: 1,
                },
                ErrorCode::Timeout,
            ),
            (XbergError::Other("t".to_string()), ErrorCode::Other),
            (XbergError::Cancelled, ErrorCode::Cancelled),
            (XbergError::security("t"), ErrorCode::Security),
            (XbergError::transcription("t"), ErrorCode::Transcription),
            (XbergError::reranking("t"), ErrorCode::Reranking),
        ];

        for (error, expected) in cases {
            let api_error = ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error);
            assert_eq!(api_error.body.code, expected);
        }
    }
}

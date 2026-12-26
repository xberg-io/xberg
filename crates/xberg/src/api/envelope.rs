//! Gives every error response the [`ErrorResponse`] body and the request's id.

use axum::{
    Json,
    body::Body,
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::types::{ErrorCode, ErrorResponse};

/// Put the request's `x-request-id` into the body of an error response, and give the responses
/// that axum and tower-http answer in plain text or with no body the same JSON shape.
///
/// An error response is recognised by the [`ErrorResponse`] in its extensions, so this never
/// reads or buffers a response body. The status and the other headers are kept.
pub(super) async fn error_envelope(request: Request, next: Next) -> Response {
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let (mut parts, body) = next.run(request).await.into_parts();
    let error = parts.extensions.remove::<ErrorResponse>().or_else(|| {
        let (code, message) = match parts.status {
            StatusCode::PAYLOAD_TOO_LARGE => (ErrorCode::PayloadTooLarge, "request body exceeds the configured limit"),
            StatusCode::METHOD_NOT_ALLOWED => (ErrorCode::MethodNotAllowed, "method not allowed"),
            _ => return None,
        };
        Some(ErrorResponse {
            code,
            message: message.to_string(),
            request_id: None,
        })
    });
    let Some(mut error) = error else {
        return Response::from_parts(parts, body);
    };
    error.request_id = request_id;
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.remove(header::CONTENT_TYPE);
    let (json_parts, json_body): (_, Body) = Json(error).into_response().into_parts();
    parts.headers.extend(json_parts.headers);
    Response::from_parts(parts, json_body)
}

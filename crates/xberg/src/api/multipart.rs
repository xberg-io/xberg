//! Reading multipart fields under the server's per-field size limit.

use axum::{body::Bytes, extract::multipart::Field, http::StatusCode};
use bytes::BytesMut;

use super::{
    error::ApiError,
    types::{ApiSizeLimits, ErrorCode},
};

/// The most bytes one multipart field may hold. The router sets it as a request extension from
/// [`ApiSizeLimits::max_multipart_field_bytes`]; a route without it uses the default limits.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MaxFieldBytes(pub(crate) usize);

impl Default for MaxFieldBytes {
    fn default() -> Self {
        Self(ApiSizeLimits::default().max_multipart_field_bytes)
    }
}

impl MaxFieldBytes {
    /// Read a whole field, stopping with 413 at the first chunk that passes the limit.
    pub(super) async fn read(self, mut field: Field<'_>) -> Result<Bytes, ApiError> {
        let name = field.name().unwrap_or("").to_string();
        let mut data = BytesMut::new();
        while let Some(chunk) = field.chunk().await.map_err(|e| invalid_field(e.to_string()))? {
            if chunk.len() > self.0.saturating_sub(data.len()) {
                return Err(ApiError::with_message(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    ErrorCode::PayloadTooLarge,
                    format!("multipart field '{name}' exceeds the limit of {} bytes", self.0),
                ));
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data.freeze())
    }

    /// Like [`Self::read`], for a field that must be UTF-8 text. A leading byte order mark is dropped.
    pub(super) async fn read_text(self, field: Field<'_>) -> Result<String, ApiError> {
        let data = self.read(field).await?;
        let text = std::str::from_utf8(&data).map_err(|e| invalid_field(e.to_string()))?;
        Ok(text.strip_prefix('\u{feff}').unwrap_or(text).to_string())
    }
}

fn invalid_field(message: String) -> ApiError {
    ApiError::validation(crate::error::XbergError::validation(message))
}

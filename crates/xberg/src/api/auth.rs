//! Optional bearer-token authentication for the REST API.
//!
//! The token is `ServerConfig::api_token`, which `XBERG_API_TOKEN` sets. With a token set, every route except `GET /health`,
//! `GET /ready` and `/admin/*` requires `Authorization: Bearer <token>` or `X-Api-Key: <token>`. Without one the
//! API is open, which is only acceptable when it cannot be reached from another host: binding a
//! non-loopback address without a token is refused at startup unless
//! `XBERG_ALLOW_UNAUTHENTICATED` is truthy.
//!
//! The `/admin` routes take `ServerConfig::admin_token` (`XBERG_ADMIN_TOKEN`) instead. Without one
//! they answer `403`, whatever address the server is bound to. The MCP HTTP transport accepts
//! either token and lets only the admin token change the cache.

use std::sync::Arc;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::{error::ApiError, types::ErrorCode};
#[cfg(feature = "mcp-http")]
use crate::core::server_auth::AdminCredential;
pub(crate) use crate::core::server_auth::ApiAuth;
use crate::core::server_auth::{ADMIN_TOKEN_ENV, API_TOKEN_ENV, constant_time_eq};

impl ApiAuth {
    /// Wrap `router` in the bearer-token check when a token is configured.
    pub(crate) fn protect<S>(&self, router: Router<S>) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        match self.token() {
            Some(token) => router.layer(axum::middleware::from_fn_with_state(
                Arc::clone(token),
                require_api_token,
            )),
            None => {
                tracing::warn!("API authentication disabled ({API_TOKEN_ENV} not set)");
                router
            }
        }
    }

    /// Wrap the admin routes in the admin-token check, which applies whether or not a token is set.
    pub(crate) fn protect_admin<S>(&self, router: Router<S>) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        if self.admin_token().is_none() {
            tracing::info!("Admin routes answer 403 ({ADMIN_TOKEN_ENV} not set)");
        }
        router.layer(axum::middleware::from_fn_with_state(
            self.admin_token().cloned(),
            require_admin_token,
        ))
    }

    /// Wrap the MCP HTTP route: it takes either token when an API token is configured, and marks
    /// a request that carries the admin token with [`AdminCredential`].
    #[cfg(feature = "mcp-http")]
    pub(crate) fn protect_mcp<S>(&self, router: Router<S>) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        if self.token().is_none() {
            tracing::warn!("API authentication disabled ({API_TOKEN_ENV} not set)");
        }
        router.layer(axum::middleware::from_fn_with_state(self.clone(), require_mcp_token))
    }
}

/// A single authentication header's value: absent, a usable token, or malformed/repeated.
#[derive(Clone, Copy)]
enum TokenHeader<'a> {
    Absent,
    Present(&'a str),
    Invalid,
}

/// Extract the token from a single `Authorization: Bearer <token>` header. Repeated headers
/// and extra whitespace are rejected rather than guessed at.
fn bearer_token(headers: &HeaderMap) -> TokenHeader<'_> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return TokenHeader::Absent;
    };
    if values.next().is_some() {
        return TokenHeader::Invalid;
    }
    let Ok(text) = value.to_str() else {
        return TokenHeader::Invalid;
    };
    let Some((scheme, token)) = text.split_once(' ') else {
        return TokenHeader::Invalid;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return TokenHeader::Invalid;
    }
    TokenHeader::Present(token)
}

/// Extract the token from a single `X-Api-Key` header, the credential header Open WebUI's
/// Docling engine sends. Repeated headers are rejected rather than guessed at.
fn api_key_token(headers: &HeaderMap) -> TokenHeader<'_> {
    let mut values = headers.get_all("x-api-key").iter();
    let Some(value) = values.next() else {
        return TokenHeader::Absent;
    };
    if values.next().is_some() {
        return TokenHeader::Invalid;
    }
    match value.to_str() {
        Ok(token) => TokenHeader::Present(token),
        Err(_) => TokenHeader::Invalid,
    }
}

/// Whether the request carries a credential header at all.
fn has_credential(headers: &HeaderMap) -> bool {
    headers.contains_key(header::AUTHORIZATION) || headers.contains_key("x-api-key")
}

/// Whether the request carries the configured token in either accepted credential header.
///
/// A malformed or repeated header, or one present header that does not match, rejects the
/// request even when the other header is valid; credentials are never guessed at.
fn token_authorized(headers: &HeaderMap, expected: &str) -> bool {
    let bearer = bearer_token(headers);
    let api_key = api_key_token(headers);
    if matches!(bearer, TokenHeader::Invalid) || matches!(api_key, TokenHeader::Invalid) {
        return false;
    }
    let mut presented = false;
    for header in [bearer, api_key] {
        if let TokenHeader::Present(token) = header {
            presented = true;
            if !constant_time_eq(token.as_bytes(), expected.as_bytes()) {
                return false;
            }
        }
    }
    presented
}

fn forbidden(message: &'static str) -> Response {
    ApiError::with_message(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message).into_response()
}

fn unauthorized() -> Response {
    let mut response = ApiError::with_message(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "Missing or invalid API token",
    )
    .into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

/// Middleware rejecting requests that do not carry the configured API token.
///
/// CORS preflight (`OPTIONS`) is answered by the CORS layer before this runs.
pub(crate) async fn require_api_token(State(expected): State<Arc<str>>, request: Request, next: Next) -> Response {
    if token_authorized(request.headers(), &expected) {
        next.run(request).await
    } else {
        unauthorized()
    }
}

/// Middleware of the admin routes. Without a configured admin token every request gets `403`;
/// otherwise one with no credential gets `401` and one with another credential `403`.
async fn require_admin_token(State(expected): State<Option<Arc<str>>>, request: Request, next: Next) -> Response {
    let Some(expected) = expected else {
        return forbidden("The admin routes are disabled: the server has no admin token");
    };
    if !has_credential(request.headers()) {
        return unauthorized();
    }
    if !token_authorized(request.headers(), &expected) {
        return forbidden("The admin token is required");
    }
    next.run(request).await
}

/// Middleware of the MCP HTTP route: see [`ApiAuth::protect_mcp`].
#[cfg(feature = "mcp-http")]
async fn require_mcp_token(State(auth): State<ApiAuth>, mut request: Request, next: Next) -> Response {
    let admin = auth
        .admin_token()
        .map(|token| token.as_ref())
        .is_some_and(|expected| token_authorized(request.headers(), expected));
    if admin {
        request.extensions_mut().insert(AdminCredential);
    } else if auth
        .token()
        .map(|token| token.as_ref())
        .is_some_and(|expected| !token_authorized(request.headers(), expected))
    {
        return unauthorized();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn admin_routes_answer_only_the_admin_token() {
        use tower::ServiceExt;

        async fn status(admin: Option<&str>, header: Option<(&str, &str)>) -> StatusCode {
            let router = ApiAuth::new(Some("api"), false)
                .with_admin_token(admin)
                .protect_admin(Router::new().route("/admin/x", axum::routing::get(|| async { "ok" })));
            let mut request = axum::http::Request::builder().uri("/admin/x");
            if let Some((name, value)) = header {
                request = request.header(name, value);
            }
            let request = request.body(axum::body::Body::empty()).unwrap();
            router.oneshot(request).await.unwrap().status()
        }

        let admin = Some("adm1n");
        for (header, expected) in [
            (Some(("authorization", "Bearer adm1n")), StatusCode::OK),
            (Some(("x-api-key", "adm1n")), StatusCode::OK),
            (None, StatusCode::UNAUTHORIZED),
            (Some(("authorization", "Bearer api")), StatusCode::FORBIDDEN),
            (Some(("x-api-key", "wrong")), StatusCode::FORBIDDEN),
            (Some(("authorization", "Basic adm1n")), StatusCode::FORBIDDEN),
        ] {
            assert_eq!(status(admin, header).await, expected, "{header:?}");
        }
        for header in [
            None,
            Some(("authorization", "Bearer api")),
            Some(("authorization", "Bearer adm1n")),
        ] {
            assert_eq!(status(None, header).await, StatusCode::FORBIDDEN, "{header:?}");
        }
    }
}

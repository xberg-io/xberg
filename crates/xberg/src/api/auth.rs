//! Optional bearer-token authentication for the REST API.
//!
//! The token comes from `XBERG_API_TOKEN`. With a token set, every route except `GET /health` and
//! `GET /ready` requires `Authorization: Bearer <token>` or `X-Api-Key: <token>`. Without one the
//! API is open, which is only acceptable when it cannot be reached from another host: binding a
//! non-loopback address without a token is refused at startup unless
//! `XBERG_ALLOW_UNAUTHENTICATED` is truthy.

use std::net::IpAddr;
use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::types::ErrorResponse;
use crate::{Result, XbergError};

/// Environment variable holding the bearer token that protects the API.
pub(crate) const API_TOKEN_ENV: &str = "XBERG_API_TOKEN";

/// Environment variable that lets the server start on a non-loopback address without a token.
pub(crate) const ALLOW_UNAUTHENTICATED_ENV: &str = "XBERG_ALLOW_UNAUTHENTICATED";

/// Authentication settings for the REST API and the MCP HTTP transport.
///
/// The bearer token must be printable ASCII: it is compared byte-for-byte against the
/// `Authorization` header, which clients can only send as printable ASCII, so any other value
/// is rejected at startup. `XBERG_ALLOW_UNAUTHENTICATED` assumes the network in front of the
/// server is trusted.
#[cfg_attr(alef, alef(skip))]
#[derive(Clone, Default)]
pub struct ApiAuth {
    token: Option<Arc<str>>,
    allow_unauthenticated: bool,
}

impl std::fmt::Debug for ApiAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiAuth")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("allow_unauthenticated", &self.allow_unauthenticated)
            .finish()
    }
}

impl ApiAuth {
    /// Build settings from an explicit token (blank counts as unset) and opt-out flag.
    pub fn new(token: Option<&str>, allow_unauthenticated: bool) -> Self {
        Self {
            token: token.map(str::trim).filter(|t| !t.is_empty()).map(Arc::from),
            allow_unauthenticated,
        }
    }

    pub(crate) fn from_env() -> Self {
        let allow = std::env::var(ALLOW_UNAUTHENTICATED_ENV)
            .map(|v| parse_truthy(&v))
            .unwrap_or(false);
        Self::new(std::env::var(API_TOKEN_ENV).ok().as_deref(), allow)
    }

    /// Wrap `router` in the bearer-token check when a token is configured.
    pub(crate) fn protect<S>(&self, router: Router<S>) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        match &self.token {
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

    /// Refuse a token that no request can ever match.
    ///
    /// The expected token is compared against the `Authorization` header value, which must be
    /// printable ASCII. Any other byte, such as the `é` in `secrét`, makes `HeaderValue::to_str`
    /// fail for every request, so the server would start and then reject all of them. The error
    /// never echoes the token.
    pub(crate) fn validate(&self) -> Result<()> {
        let Some(token) = &self.token else {
            return Ok(());
        };
        if token.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return Ok(());
        }
        Err(XbergError::validation(format!(
            "{API_TOKEN_ENV} must contain only printable ASCII characters (0x20-0x7E) so it can be \
             sent in an Authorization: Bearer or X-Api-Key header"
        )))
    }

    /// Refuse an unauthenticated server that is reachable from other hosts.
    pub(crate) fn check_bind(&self, ip: IpAddr) -> Result<()> {
        if self.token.is_some() || ip.is_loopback() {
            return Ok(());
        }
        if self.allow_unauthenticated {
            tracing::warn!(
                "API bound to {ip} without authentication ({ALLOW_UNAUTHENTICATED_ENV} is set); \
                 anyone who can reach this port can run extractions"
            );
            return Ok(());
        }
        Err(XbergError::validation(format!(
            "Refusing to bind {ip} without authentication. Set {API_TOKEN_ENV} to a secret bearer token, \
             or set {ALLOW_UNAUTHENTICATED_ENV}=true to run an open API (for example behind a trusted \
             reverse proxy or on a private network)."
        )))
    }
}

fn parse_truthy(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// Compare two byte strings without short-circuiting on the first difference or on length.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    std::hint::black_box(diff) == 0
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
fn bearer_token(request: &Request) -> TokenHeader<'_> {
    let mut values = request.headers().get_all(header::AUTHORIZATION).iter();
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
fn api_key_token(request: &Request) -> TokenHeader<'_> {
    let mut values = request.headers().get_all("x-api-key").iter();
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

/// Whether the request carries the configured token in either accepted credential header.
///
/// A malformed or repeated header, or one present header that does not match, rejects the
/// request even when the other header is valid; credentials are never guessed at.
fn token_authorized(request: &Request, expected: &str) -> bool {
    let bearer = bearer_token(request);
    let api_key = api_key_token(request);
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

fn unauthorized() -> Response {
    let body = ErrorResponse {
        error_type: "Unauthorized".to_string(),
        message: "Missing or invalid API token".to_string(),
        traceback: None,
        status_code: StatusCode::UNAUTHORIZED.as_u16(),
    };
    let mut response = (StatusCode::UNAUTHORIZED, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

/// Middleware rejecting requests that do not carry the configured API token.
///
/// CORS preflight (`OPTIONS`) is answered by the CORS layer before this runs.
pub(crate) async fn require_api_token(State(expected): State<Arc<str>>, request: Request, next: Next) -> Response {
    if token_authorized(&request, &expected) {
        next.run(request).await
    } else {
        unauthorized()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_matches_only_identical_bytes() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"", b"secret"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn allow_unauthenticated_parsing() {
        for (value, expected) in [
            ("1", true),
            ("true", true),
            ("TRUE", true),
            (" yes ", true),
            ("on", true),
            ("0", false),
            ("false", false),
            ("junk", false),
            ("", false),
        ] {
            assert_eq!(parse_truthy(value), expected, "{value:?}");
        }
    }

    #[test]
    fn blank_token_counts_as_unset() {
        assert!(ApiAuth::new(Some("   "), false).token.is_none());
        assert!(ApiAuth::new(Some("abc"), false).token.is_some());
    }

    #[test]
    fn validate_rejects_a_token_that_cannot_be_sent() {
        for token in ["secrét", "tab\tseparated", "del\u{7f}"] {
            let err = ApiAuth::new(Some(token), false).validate().unwrap_err().to_string();
            assert!(err.contains(API_TOKEN_ENV), "{err}");
            assert!(!err.contains(token), "the error must not echo the token: {err}");
        }
    }

    #[test]
    fn validate_accepts_ascii_tokens_and_an_unset_token() {
        assert!(ApiAuth::new(Some("s3cret-token._~+/="), false).validate().is_ok());
        assert!(ApiAuth::new(Some("two words"), false).validate().is_ok());
        assert!(ApiAuth::new(None, false).validate().is_ok());
    }

    #[test]
    fn check_bind_allows_loopback_without_token() {
        let auth = ApiAuth::new(None, false);
        assert!(auth.check_bind("127.0.0.1".parse().unwrap()).is_ok());
        assert!(auth.check_bind("::1".parse().unwrap()).is_ok());
    }

    #[test]
    fn check_bind_refuses_off_loopback_without_token() {
        let err = ApiAuth::new(None, false)
            .check_bind("0.0.0.0".parse().unwrap())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(API_TOKEN_ENV) && err.contains(ALLOW_UNAUTHENTICATED_ENV),
            "{err}"
        );
    }

    #[test]
    fn check_bind_allows_off_loopback_with_token_or_opt_out() {
        let ip: IpAddr = "0.0.0.0".parse().unwrap();
        assert!(ApiAuth::new(Some("t"), false).check_bind(ip).is_ok());
        assert!(ApiAuth::new(None, true).check_bind(ip).is_ok());
    }

    #[test]
    fn debug_output_redacts_the_token() {
        let rendered = format!("{:?}", ApiAuth::new(Some("hunter2"), false));
        assert!(!rendered.contains("hunter2"));
    }
}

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

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use super::{error::ApiError, types::ErrorCode};
use crate::core::{
    ServerConfig,
    server_config::{env, resolve_host, token_is_sendable},
};
use crate::{Result, XbergError};

/// Environment variable holding the bearer token that protects the API.
pub(crate) const API_TOKEN_ENV: &str = env::API_TOKEN;

/// Environment variable holding the bearer token of the admin routes.
pub(crate) const ADMIN_TOKEN_ENV: &str = env::ADMIN_TOKEN;

/// Environment variable that lets the server start on a non-loopback address without a token.
pub(crate) const ALLOW_UNAUTHENTICATED_ENV: &str = env::ALLOW_UNAUTHENTICATED;

/// Authentication settings for the REST API and the MCP HTTP transport.
///
/// Both tokens must be printable ASCII: each is compared byte-for-byte against the
/// `Authorization` header, which clients can only send as printable ASCII, so any other value
/// is rejected at startup. `XBERG_ALLOW_UNAUTHENTICATED` assumes the network in front of the
/// server is trusted.
#[derive(Clone, Default)]
pub(crate) struct ApiAuth {
    token: Option<Arc<str>>,
    admin_token: Option<Arc<str>>,
    allow_unauthenticated: bool,
}

impl std::fmt::Debug for ApiAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiAuth")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("admin_token", &self.admin_token.as_ref().map(|_| "<redacted>"))
            .field("allow_unauthenticated", &self.allow_unauthenticated)
            .finish()
    }
}

impl ApiAuth {
    /// Build settings from an explicit token (blank counts as unset) and opt-out flag.
    pub fn new(token: Option<&str>, allow_unauthenticated: bool) -> Self {
        Self {
            token: shared_token(token),
            admin_token: None,
            allow_unauthenticated,
        }
    }

    /// The same settings with `token` as the admin token (blank counts as unset).
    pub(crate) fn with_admin_token(mut self, token: Option<&str>) -> Self {
        self.admin_token = shared_token(token);
        self
    }

    /// The settings of `server`.
    pub(crate) fn from_server(server: &ServerConfig) -> Self {
        Self::new(server.bearer_token(), server.allow_unauthenticated).with_admin_token(server.admin_bearer_token())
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

    /// Wrap the admin routes in the admin-token check, which applies whether or not a token is set.
    pub(crate) fn protect_admin<S>(&self, router: Router<S>) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        if self.admin_token.is_none() {
            tracing::info!("Admin routes answer 403 ({ADMIN_TOKEN_ENV} not set)");
        }
        router.layer(axum::middleware::from_fn_with_state(
            self.admin_token.clone(),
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
        if self.token.is_none() {
            tracing::warn!("API authentication disabled ({API_TOKEN_ENV} not set)");
        }
        router.layer(axum::middleware::from_fn_with_state(self.clone(), require_mcp_token))
    }

    /// Refuse a token that no request can ever match, and warn when both tokens are the same.
    ///
    /// An expected token is compared against a header value, which must be printable ASCII. Any
    /// other byte, such as the `é` in `secrét`, makes `HeaderValue::to_str` fail for every
    /// request, so the server would start and then reject all of them. The error never echoes
    /// the token.
    pub(crate) fn validate(&self) -> Result<()> {
        for (token, variable) in [(&self.token, API_TOKEN_ENV), (&self.admin_token, ADMIN_TOKEN_ENV)] {
            if token.as_deref().is_some_and(|token| !token_is_sendable(token)) {
                return Err(XbergError::validation(format!(
                    "{variable} must contain only printable ASCII characters (0x20-0x7E) so it can be \
                     sent in an Authorization: Bearer or X-Api-Key header"
                )));
            }
        }
        if self.token.is_some() && self.token == self.admin_token {
            tracing::warn!("{ADMIN_TOKEN_ENV} equals {API_TOKEN_ENV}: every API client can use the admin routes");
        }
        Ok(())
    }

    /// The addresses `host` names, in the order to try to bind them. `host` is an IP address or a
    /// name the system resolves, and every address it resolves to must pass [`Self::check_bind`].
    /// Resolving blocks the thread, so call this only during startup.
    pub(crate) fn bind_addresses(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>> {
        let addresses = resolve_host(host, port)
            .map_err(|e| XbergError::validation(format!("Invalid host address '{host}': {e}")))?;
        if addresses.is_empty() {
            return Err(XbergError::validation(format!(
                "Invalid host address '{host}': it resolves to no address"
            )));
        }
        for address in &addresses {
            self.check_bind(address.ip())?;
        }
        Ok(addresses)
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

fn shared_token(token: Option<&str>) -> Option<Arc<str>> {
    token.map(str::trim).filter(|t| !t.is_empty()).map(Arc::from)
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

/// Request extension of an MCP HTTP request that carries the admin token.
#[cfg(feature = "mcp-http")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct AdminCredential;

/// Middleware of the MCP HTTP route: see [`ApiAuth::protect_mcp`].
#[cfg(feature = "mcp-http")]
async fn require_mcp_token(State(auth): State<ApiAuth>, mut request: Request, next: Next) -> Response {
    let admin = auth
        .admin_token
        .as_deref()
        .is_some_and(|expected| token_authorized(request.headers(), expected));
    if admin {
        request.extensions_mut().insert(AdminCredential);
    } else if auth
        .token
        .as_deref()
        .is_some_and(|expected| !token_authorized(request.headers(), expected))
    {
        return unauthorized();
    }
    next.run(request).await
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
    fn from_server_takes_the_token_and_the_opt_out_of_the_config() {
        let auth = ApiAuth::from_server(&ServerConfig {
            api_token: Some(" s3cret ".to_string()),
            ..ServerConfig::default()
        });
        assert_eq!(auth.token.as_deref(), Some("s3cret"));
        assert!(!auth.allow_unauthenticated);

        let open = ApiAuth::from_server(&ServerConfig {
            api_token: Some("  ".to_string()),
            allow_unauthenticated: true,
            ..ServerConfig::default()
        });
        assert!(open.token.is_none());
        assert!(open.allow_unauthenticated);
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
    fn should_resolve_a_host_name_and_an_ip_address_to_bind_addresses() {
        let auth = ApiAuth::new(None, false);

        let named = auth.bind_addresses("localhost", 8000).expect("localhost resolves");

        assert!(!named.is_empty());
        assert!(
            named
                .iter()
                .all(|address| address.ip().is_loopback() && address.port() == 8000)
        );
        for host in ["::1", "[::1]"] {
            assert_eq!(
                auth.bind_addresses(host, 8000).expect("IPv6 loopback"),
                ["[::1]:8000".parse::<SocketAddr>().unwrap()]
            );
        }
    }

    #[test]
    fn should_refuse_a_host_that_does_not_resolve_or_is_exposed_without_a_token() {
        let auth = ApiAuth::new(None, false);

        let exposed = auth.bind_addresses("0.0.0.0", 8000).unwrap_err().to_string();
        let unknown = auth.bind_addresses("host.invalid", 8000).unwrap_err().to_string();

        assert!(exposed.contains("Refusing to bind 0.0.0.0"), "{exposed}");
        assert!(unknown.contains("Invalid host address 'host.invalid'"), "{unknown}");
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
    fn debug_output_redacts_the_tokens() {
        let auth = ApiAuth::new(Some("hunter2"), false).with_admin_token(Some("sesame42"));
        let rendered = format!("{auth:?}");
        assert!(!rendered.contains("hunter2"));
        assert!(!rendered.contains("sesame42"));
    }

    #[test]
    fn from_server_takes_the_admin_token_of_the_config() {
        let auth = ApiAuth::from_server(&ServerConfig {
            admin_token: Some(" adm1n ".to_string()),
            ..ServerConfig::default()
        });
        assert_eq!(auth.admin_token.as_deref(), Some("adm1n"));
        assert!(auth.token.is_none());

        let blank = ApiAuth::new(None, false).with_admin_token(Some("  "));
        assert!(blank.admin_token.is_none());
    }

    #[test]
    fn validate_rejects_an_admin_token_that_cannot_be_sent() {
        let auth = ApiAuth::new(None, false).with_admin_token(Some("secrét"));

        let err = auth.validate().unwrap_err().to_string();

        assert!(err.contains(ADMIN_TOKEN_ENV), "{err}");
        assert!(!err.contains("secrét"), "the error must not echo the token: {err}");
    }

    #[test]
    fn an_admin_token_alone_does_not_allow_an_exposed_bind() {
        let auth = ApiAuth::new(None, false).with_admin_token(Some("adm1n"));

        assert!(auth.check_bind("0.0.0.0".parse().unwrap()).is_err());
    }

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

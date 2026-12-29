//! Authentication state and startup policy shared by server transports.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use super::{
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
    pub(crate) fn new(token: Option<&str>, allow_unauthenticated: bool) -> Self {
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

    pub(crate) fn token(&self) -> Option<&Arc<str>> {
        self.token.as_ref()
    }

    pub(crate) fn admin_token(&self) -> Option<&Arc<str>> {
        self.admin_token.as_ref()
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
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

/// Marker attached to a request authorized with the admin token.
#[cfg(feature = "mcp-http")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct AdminCredential;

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
}

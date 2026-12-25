//! Whether the API server a configuration describes starts, and with what authentication. The
//! tokens are never reported.

use super::DoctorCheck;
use crate::core::ServerConfig;
use crate::core::server_config::{env, resolve_host, token_is_sendable};

pub(super) fn check(server: &ServerConfig) -> DoctorCheck {
    const NAME: &str = "server.auth";
    let host = &server.host;
    if server
        .admin_bearer_token()
        .is_some_and(|token| !token_is_sendable(token))
    {
        return DoctorCheck::fail(
            NAME,
            format!("{} must contain only printable ASCII characters", env::ADMIN_TOKEN),
        );
    }
    let addresses = match resolve_host(host, server.port) {
        Ok(addresses) if !addresses.is_empty() => addresses,
        _ => return DoctorCheck::fail(NAME, format!("{host} does not resolve, so the server cannot bind it")),
    };
    // Like startup: every address must be loopback for a server without a token. ~keep
    let loopback = addresses.iter().all(|address| address.ip().is_loopback());
    match server.bearer_token() {
        Some(token) if !token_is_sendable(token) => DoctorCheck::fail(
            NAME,
            format!("{} must contain only printable ASCII characters", env::API_TOKEN),
        ),
        Some(_) => DoctorCheck::pass(NAME, "an API token is set"),
        None if loopback => DoctorCheck::pass(NAME, format!("{host} is loopback; no API token is set")),
        None if server.allow_unauthenticated => DoctorCheck::warn(
            NAME,
            format!(
                "{host} is served without authentication ({})",
                env::ALLOW_UNAUTHENTICATED
            ),
        ),
        None => DoctorCheck::fail(
            NAME,
            format!(
                "the server refuses to bind {host} without a token; set {} or {}",
                env::API_TOKEN,
                env::ALLOW_UNAUTHENTICATED
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::ProbeStatus;

    fn server(host: &str, token: Option<&str>, allow_unauthenticated: bool) -> ServerConfig {
        ServerConfig {
            host: host.to_string(),
            api_token: token.map(str::to_string),
            allow_unauthenticated,
            ..ServerConfig::default()
        }
    }

    #[test]
    fn should_pass_with_a_token_or_a_loopback_host_and_fail_otherwise() {
        for (host, token, allow, expected) in [
            ("127.0.0.1", None, false, ProbeStatus::Pass),
            ("::1", None, false, ProbeStatus::Pass),
            ("[::1]", None, false, ProbeStatus::Pass),
            ("host.invalid", Some("hunter2"), false, ProbeStatus::Fail),
            ("localhost", None, false, ProbeStatus::Pass),
            ("0.0.0.0", Some("hunter2"), false, ProbeStatus::Pass),
            ("0.0.0.0", None, true, ProbeStatus::Warn),
            ("0.0.0.0", None, false, ProbeStatus::Fail),
            ("0.0.0.0", Some("  "), false, ProbeStatus::Fail),
            ("127.0.0.1", Some("secrét"), false, ProbeStatus::Fail),
        ] {
            let check = check(&server(host, token, allow));

            assert_eq!(check.name, "server.auth");
            assert_eq!(check.status, expected, "{host} {token:?} {allow}: {}", check.message);
            assert!(!check.message.contains("hunter2") && !check.message.contains("secrét"));
        }
    }

    #[test]
    fn should_fail_for_an_admin_token_that_cannot_be_sent() {
        let check = check(&ServerConfig {
            admin_token: Some("secrét".to_string()),
            ..ServerConfig::default()
        });

        assert_eq!(check.status, ProbeStatus::Fail);
        assert_eq!(
            check.message,
            "XBERG_ADMIN_TOKEN must contain only printable ASCII characters"
        );
    }
}

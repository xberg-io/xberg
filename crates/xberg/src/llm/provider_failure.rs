//! Marks a provider rejection that repeats for the same request, so a cached result stays valid.

use liter_llm::LiterLlmError;

/// A failed provider call, carried as the source of the stage error that reports it.
#[derive(Debug)]
pub(crate) struct ProviderCallFailure {
    permanent: bool,
    source: LiterLlmError,
}

impl std::fmt::Display for ProviderCallFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.source, f)
    }
}

impl std::error::Error for ProviderCallFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl ProviderCallFailure {
    pub(crate) fn new(source: LiterLlmError) -> Self {
        Self {
            permanent: is_permanent(&source),
            source,
        }
    }
}

/// Rejections the provider answers identically on every retry of the same request. `Authentication`
/// is excluded: Google reports an invalid key as a 400 that is fixed by changing the credential,
/// and a rotated key must not be served from a cached failure. liter-llm maps every 4xx it has no
/// variant for (402 billing, 409, 423, 451, ...) to `BadRequest`, so that variant is permanent only
/// for the statuses that reject the request itself, and not when the provider's structured error
/// code or type names a credential problem. The enum is `#[non_exhaustive]`, so a new variant is
/// transient until it is listed here.
fn is_permanent(error: &LiterLlmError) -> bool {
    match error {
        LiterLlmError::BadRequest { status, .. } => {
            matches!(status, 400 | 405 | 413 | 422) && !names_credential_problem(error)
        }
        LiterLlmError::ContextWindowExceeded { .. }
        | LiterLlmError::ContentPolicy { .. }
        | LiterLlmError::NotFound { .. } => true,
        _ => false,
    }
}

/// Whether the provider's own error `code` or `type` reports an invalid or unauthorized credential,
/// as gateways that answer a bad key with a plain 400 do.
fn names_credential_problem(error: &LiterLlmError) -> bool {
    const MARKERS: [&str; 4] = ["api_key", "apikey", "authentication", "permission"];
    error.upstream().is_some_and(|upstream| {
        [upstream.code.as_deref(), upstream.error_type.as_deref()]
            .into_iter()
            .flatten()
            .map(str::to_ascii_lowercase)
            .any(|field| MARKERS.iter().any(|marker| field.contains(marker)))
    })
}

/// Whether any error in the source chain is a permanent provider rejection.
pub(crate) fn is_permanent_provider_failure(error: &crate::XbergError) -> bool {
    let mut current = std::error::Error::source(error);
    while let Some(cause) = current {
        if let Some(failure) = cause.downcast_ref::<ProviderCallFailure>() {
            return failure.permanent;
        }
        current = cause.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> String {
        "m".to_string()
    }

    #[allow(clippy::field_reassign_with_default)]
    fn upstream(code: Option<&str>, error_type: Option<&str>) -> liter_llm::UpstreamError {
        let mut detail = liter_llm::UpstreamError::default();
        detail.status = 400;
        detail.code = code.map(str::to_string);
        detail.error_type = error_type.map(str::to_string);
        detail
    }

    #[test]
    fn classifies_every_variant() {
        let cases: Vec<(LiterLlmError, bool)> = vec![
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 400,
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 422,
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 405,
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 413,
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 402,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 409,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 451,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 400,
                    upstream: Some(Box::new(upstream(Some("invalid_api_key"), None))),
                },
                false,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 400,
                    upstream: Some(Box::new(upstream(None, Some("authentication_error")))),
                },
                false,
            ),
            (
                LiterLlmError::BadRequest {
                    message: m(),
                    status: 400,
                    upstream: Some(Box::new(upstream(None, Some("invalid_request_error")))),
                },
                true,
            ),
            (
                LiterLlmError::ContextWindowExceeded {
                    message: m(),
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::ContentPolicy {
                    message: m(),
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::NotFound {
                    message: m(),
                    upstream: None,
                },
                true,
            ),
            (
                LiterLlmError::Authentication {
                    message: m(),
                    status: 401,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::Authentication {
                    message: m(),
                    status: 400,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::RateLimited {
                    message: m(),
                    retry_after: None,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::ProviderQuotaExceeded {
                    message: m(),
                    status: 429,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::ServerError {
                    message: m(),
                    status: 500,
                    upstream: None,
                },
                false,
            ),
            (
                LiterLlmError::ServiceUnavailable {
                    message: m(),
                    status: 503,
                    retry_after: None,
                    upstream: None,
                },
                false,
            ),
            (LiterLlmError::Timeout, false),
            (LiterLlmError::Network { message: m() }, false),
            (LiterLlmError::Streaming { message: m() }, false),
            (
                LiterLlmError::EndpointNotSupported {
                    endpoint: "e".into(),
                    provider: "p".into(),
                },
                false,
            ),
            (
                LiterLlmError::InvalidHeader {
                    name: "n".into(),
                    reason: "r".into(),
                },
                false,
            ),
            (LiterLlmError::Serialization { message: m() }, false),
            (
                LiterLlmError::BudgetExceeded {
                    message: m(),
                    model: None,
                },
                false,
            ),
            (LiterLlmError::HookRejected { message: m() }, false),
            (LiterLlmError::InternalError { message: m() }, false),
            (
                LiterLlmError::OutboundForbidden {
                    url: "u".into(),
                    reason: "r".into(),
                },
                false,
            ),
            (LiterLlmError::IdempotencyConflict { key: "k".into() }, false),
            (LiterLlmError::IdempotencyInFlight { key: "k".into() }, false),
        ];
        for (error, permanent) in cases {
            let shown = error.to_string();
            let wrapped = crate::XbergError::parsing_with_source("failed", ProviderCallFailure::new(error));
            assert_eq!(is_permanent_provider_failure(&wrapped), permanent, "{shown}");
        }
    }

    #[test]
    fn an_error_without_the_marker_is_not_permanent() {
        assert!(!is_permanent_provider_failure(&crate::XbergError::parsing(
            "LLM request failed"
        )));
    }

    #[test]
    fn the_marker_is_found_below_other_wrappers() {
        let marker = ProviderCallFailure::new(LiterLlmError::NotFound {
            message: m(),
            upstream: None,
        });
        let inner = crate::XbergError::parsing_with_source("inner", marker);
        let outer = crate::XbergError::parsing_with_source("outer", inner);
        assert!(is_permanent_provider_failure(&outer));
    }
}

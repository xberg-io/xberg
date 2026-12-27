//! Unified public extraction API.
//!
//! These functions are the stable, binding-generated public surface. Their
//! signatures must remain byte-identical (they are scanned by the alef binding
//! generator). The implementation delegates to a process-global default
//! [`crate::engine::Engine`]; the extraction internals live in
//! [`crate::engine`] and are a pure refactor of what previously lived here.

use std::sync::LazyLock;

use crate::Result;
use crate::cancellation::ExtractOptions;
#[cfg(feature = "url-ingestion")]
use crate::core::config::UrlExtractionConfig;
use crate::core::config::{ExtractInput, ExtractionConfig, ExtractionResult};
#[cfg(feature = "url-ingestion")]
use crate::error::map_crawl_error;
#[cfg(feature = "url-ingestion")]
use crawlberg::{CrawlEngine, MapResult};

/// Process-global default engine backing the free `extract` / `extract_batch`
/// functions. Construction is cheap and side-effect free.
static DEFAULT_ENGINE: LazyLock<crate::engine::Engine> = LazyLock::new(crate::engine::Engine::new_default);

/// Extract content from a single bytes or URI input.
pub async fn extract(input: ExtractInput, config: &ExtractionConfig) -> Result<ExtractionResult> {
    DEFAULT_ENGINE.extract(input, config, &ExtractOptions::default()).await
}

/// Extract content from a single bytes or URI input with per-call [`ExtractOptions`].
#[cfg_attr(alef, alef(skip))]
pub async fn extract_with_options(
    input: ExtractInput,
    config: &ExtractionConfig,
    options: &ExtractOptions,
) -> Result<ExtractionResult> {
    DEFAULT_ENGINE.extract(input, config, options).await
}

/// Extract one PDF bytes input with layout inference restricted to explicit 1-based pages. ~keep
///
/// This call enables layout on the native PDF route even when ordinary extraction leaves it disabled.
/// Selected pages override the automatic layout gate; an empty list skips layout inference.
/// Invalid pages are ignored with processing warnings. Both extraction caches are bypassed.
/// This additive entry point leaves existing extraction configuration structs unchanged.
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
pub async fn extract_with_layout_pages(
    input: ExtractInput,
    config: &ExtractionConfig,
    pages: Vec<u32>,
) -> Result<ExtractionResult> {
    DEFAULT_ENGINE
        .extract_with_layout_pages(input, config, pages, &ExtractOptions::default())
        .await
}

/// [`extract_with_layout_pages`] with per-call [`ExtractOptions`].
#[cfg(all(feature = "pdf", feature = "layout-detection"))]
#[cfg_attr(alef, alef(skip))]
pub async fn extract_with_layout_pages_with_options(
    input: ExtractInput,
    config: &ExtractionConfig,
    pages: Vec<u32>,
    options: &ExtractOptions,
) -> Result<ExtractionResult> {
    DEFAULT_ENGINE
        .extract_with_layout_pages(input, config, pages, options)
        .await
}

/// Extract one bytes input and redact a JSON array or JSON Lines payload from an external inspection engine.
///
/// The payload is parsed in Rust so vendor aliases and nested fields remain intact across language bindings.
/// `offset_encoding` defaults to `unicode_code_points` and `max_findings` defaults to 10,000 when omitted.
/// Unknown encodings return a validation error.
#[cfg(feature = "redaction")]
#[cfg_attr(feature = "alef-meta", alef(since = "1.3.1"))]
pub async fn extract_with_external_redaction(
    input: ExtractInput,
    config: &ExtractionConfig,
    findings_json: &str,
    offset_encoding: Option<&str>,
    max_findings: Option<u32>,
) -> Result<ExtractionResult> {
    extract_with_external_redaction_with_options(
        input,
        config,
        findings_json,
        offset_encoding,
        max_findings,
        &ExtractOptions::default(),
    )
    .await
}

/// [`extract_with_external_redaction`] with per-call [`ExtractOptions`].
#[cfg(feature = "redaction")]
#[cfg_attr(alef, alef(skip))]
pub async fn extract_with_external_redaction_with_options(
    input: ExtractInput,
    config: &ExtractionConfig,
    findings_json: &str,
    offset_encoding: Option<&str>,
    max_findings: Option<u32>,
    options: &ExtractOptions,
) -> Result<ExtractionResult> {
    let offset_encoding = offset_encoding.unwrap_or("unicode_code_points").parse()?;
    let requested_limit = max_findings.unwrap_or(crate::text::redaction::external::DEFAULT_MAX_FINDINGS);
    let default_limits = crate::extractors::security::SecurityLimits::default();
    let security_limit = crate::text::redaction::external::security_finding_limit(
        config.security_limits.as_ref().unwrap_or(&default_limits),
    );
    let effective_limit = u32::try_from(security_limit.min(requested_limit as usize)).map_err(|_| {
        crate::XbergError::validation("effective redaction finding limit exceeds the supported u32 range".to_string())
    })?;
    let findings = crate::text::redaction::parse_external_findings_bounded(findings_json, effective_limit)?;
    DEFAULT_ENGINE
        .extract_with_external_redaction(input, config, findings, offset_encoding, max_findings, options)
        .await
}

/// Extract content from multiple bytes or URI inputs.
pub async fn extract_batch(inputs: Vec<ExtractInput>, config: &ExtractionConfig) -> Result<ExtractionResult> {
    DEFAULT_ENGINE
        .extract_batch(inputs, config, &ExtractOptions::default())
        .await
}

/// Extract content from multiple bytes or URI inputs with per-call [`ExtractOptions`].
///
/// One `options.cancel` token cancels every input of the batch.
#[cfg_attr(alef, alef(skip))]
pub async fn extract_batch_with_options(
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    options: &ExtractOptions,
) -> Result<ExtractionResult> {
    DEFAULT_ENGINE.extract_batch(inputs, config, options).await
}

/// Extract a batch, handing each input's output to `on_item` as it completes instead of
/// collecting the whole batch. Shared-URL inputs are fetched in windows: their callbacks run
/// once per input, after the whole window is fetched. Recursive document-URL extraction makes
/// one callback per window with the combined output. See
/// [`crate::engine::Engine::extract_batch_streaming`].
///
/// One `options.cancel` token cancels every input of the batch.
#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[cfg_attr(alef, alef(skip))]
pub async fn extract_batch_streaming(
    inputs: Vec<ExtractInput>,
    config: &ExtractionConfig,
    on_item: impl FnMut(ExtractionResult) + Send + 'static,
    options: &ExtractOptions,
) -> Result<()> {
    DEFAULT_ENGINE
        .extract_batch_streaming(inputs, config, on_item, options)
        .await
}

/// Extract a batch from a JSON array of [`ExtractInput`] objects.
///
/// This is useful for callers that pass input values through a text-based boundary.
/// Swift exposes this as a top-level async function.
///
/// # Errors
///
/// Returns [`crate::XbergError::Validation`] for JSON that is not an array of inputs or that
/// carries an unknown key, and the errors of [`extract_batch`].
///
/// # Examples
///
/// ```swift
/// import Xberg
///
/// let inputs = """
/// [
///   {"kind":"uri","uri":"invoice.pdf","use_layout_for_markdown":true},
///   {"kind":"uri","uri":"notes.pdf","pdf_page_limit":2}
/// ]
/// """
/// let result = try await extractBatchJson(inputs, "{}")
/// ```
///
/// ```csharp
/// using Xberg;
///
/// var inputs = """
/// [
///   {"kind":"uri","uri":"invoice.pdf","use_layout_for_markdown":true},
///   {"kind":"uri","uri":"notes.pdf","pdf_page_limit":2}
/// ]
/// """;
/// var result = await XbergConverter.ExtractBatchJsonAsync(inputs, new ExtractionConfig());
/// ```
pub async fn extract_batch_json(inputs_json: &str, config: &ExtractionConfig) -> Result<ExtractionResult> {
    extract_batch_json_with_options(inputs_json, config, &ExtractOptions::default()).await
}

/// [`extract_batch_json`] with per-call [`ExtractOptions`].
#[cfg_attr(alef, alef(skip))]
pub async fn extract_batch_json_with_options(
    inputs_json: &str,
    config: &ExtractionConfig,
    options: &ExtractOptions,
) -> Result<ExtractionResult> {
    let inputs = serde_json::from_str(inputs_json)
        .map_err(|error| crate::XbergError::validation(format!("Invalid batch inputs: {error}")))?;
    extract_batch_with_options(inputs, config, options).await
}

/// Discover all pages and sitemaps reachable from `uri` without extracting document content.
///
/// Builds a [`crawlberg::CrawlEngine`] from `config.crawl`, calls
/// [`CrawlEngine::map`], and returns the set of discovered URLs as a
/// [`crawlberg::MapResult`] (re-exported as [`crate::MapResult`]).
///
/// Use this when you need the URL inventory of a site before committing to
/// full document extraction — e.g. to build a crawl queue or validate scope.
///
/// # Errors
///
/// Returns [`crate::XbergError::Validation`] if the crawl configuration fails
/// validation. A failed map operation returns [`crate::XbergError::Network`],
/// [`crate::XbergError::Timeout`], [`crate::XbergError::Security`] for a URL the
/// SSRF policy refuses, or [`crate::XbergError::Parsing`].
#[cfg(feature = "url-ingestion")]
pub async fn map_url(uri: &str, config: &UrlExtractionConfig) -> Result<MapResult> {
    let map_error = |error| map_crawl_error(error, config.crawl.request_timeout);
    config.crawl.validate().map_err(map_error)?;
    let engine = CrawlEngine::builder()
        .config(config.crawl.clone())
        .build()
        .map_err(map_error)?;
    engine.map(uri).await.map_err(map_error)
}

#[cfg(all(test, any(feature = "api", feature = "mcp")))]
mod tests {
    use super::*;

    const PROBE_CHILD_ROOT: &str = "XBERG_EXTRACT_PROBE_CHILD";

    #[test]
    fn a_call_token_reaches_the_extraction_it_cancels() {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let child = "a_call_token_reaches_the_extraction_it_cancels_child";
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, PROBE_CHILD_ROOT, child, |_| {});
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by a_call_token_reaches_the_extraction_it_cancels"]
    async fn a_call_token_reaches_the_extraction_it_cancels_child() {
        if crate::utils::test_support::child_test_root(PROBE_CHILD_ROOT).is_none() {
            return;
        }
        let mut probe = crate::cancellation::probe::Probe::register("call-options");
        let token = crate::cancellation::CancellationToken::new();
        let input = ExtractInput::from_bytes(probe.content().as_bytes().to_vec(), "text/plain", None);
        let options = ExtractOptions::default().with_cancel(token.clone());
        let call =
            tokio::spawn(async move { extract_with_options(input, &ExtractionConfig::default(), &options).await });

        let seen = probe.token().await;
        token.cancel();

        assert!(
            seen.is_cancelled(),
            "the call's token must be the one the extraction observes"
        );
        call.abort();
    }
}

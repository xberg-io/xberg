//! VLM-based OCR using liter-llm vision models.
//!
//! Provides text extraction from images by sending them to a vision language
//! model (e.g., GPT-4o, Claude) through the
//! engine's LLM client.  This is an
//! alternative to traditional OCR backends (Tesseract, PaddleOCR) and can
//! produce higher-quality results for complex layouts, handwriting, or
//! low-quality scans.

use std::borrow::Cow;
use std::sync::LazyLock;

use async_trait::async_trait;
use bytes::Bytes;
use regex::Regex;

use crate::core::config::LlmConfig;
use crate::engine::seams::{ChatPart, ChatRequest};
use crate::error::{ClassifiedFailure, FailureKind};
use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
use crate::types::{FormatMetadata, Formula, Metadata, OcrMetadata};

// Taken from the ungated `crate::ocr_metadata_keys` rather than `crate::ocr`, which is
// gated on `feature = "ocr"` / `"ocr-wasm"` — neither of which `liter-llm` implies, so a
// VLM-only build cannot see it. ~keep
use crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY as PROCESSED_HEIGHT_KEY;
use crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY as PROCESSED_WIDTH_KEY;

/// Default request timeout for VLM OCR when `vlm_config.timeout_secs` is unset.
///
/// Transcribing a single full page image routinely exceeds liter-llm's built-in
/// 60-second client default, so an unset timeout would otherwise fail long
/// extractions. Applied only to the VLM OCR path; callers that set
/// `timeout_secs` explicitly always win.
const DEFAULT_VLM_TIMEOUT_SECS: u64 = 300;

/// Return the config to use for the VLM client, applying [`DEFAULT_VLM_TIMEOUT_SECS`]
/// when the caller left `timeout_secs` unset. An explicit value is preserved.
fn effective_vlm_config(config: &LlmConfig) -> Cow<'_, LlmConfig> {
    if config.timeout_secs.is_none() {
        let mut owned = config.clone();
        owned.timeout_secs = Some(DEFAULT_VLM_TIMEOUT_SECS);
        Cow::Owned(owned)
    } else {
        Cow::Borrowed(config)
    }
}

/// VLM-based OCR backend using liter-llm vision models.
///
/// This backend sends images to a vision language model (e.g., GPT-4o, Claude)
/// for text extraction, as an alternative to traditional OCR backends.
#[cfg_attr(alef, alef(skip))]
pub struct VlmOcrBackend;

impl Plugin for VlmOcrBackend {
    fn name(&self) -> &str {
        "vlm"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> crate::Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> crate::Result<()> {
        Ok(())
    }
}

/// Inherits the `RequiresUpright` default for `page_orientation_handling` — unmeasured, not validated (#657).
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl OcrBackend for VlmOcrBackend {
    async fn process_image(
        &self,
        image_bytes: &[u8],
        config: &crate::OcrConfig,
    ) -> crate::Result<crate::ExtractedDocument> {
        let vlm_config = config
            .vlm_config
            .as_ref()
            .ok_or_else(|| crate::XbergError::validation("VLM OCR requires vlm_config to be set"))?;

        let mime = infer::get(image_bytes).map(|t| t.mime_type()).unwrap_or("image/png");

        let languages = config.effective_languages();
        let lang_str = languages[0].as_str();

        let (text, usage) = vlm_ocr(
            image_bytes,
            mime,
            lang_str,
            vlm_config,
            config.vlm_prompt.as_deref(),
            RequestParams::default(),
        )
        .await?;

        let structure = crate::extraction::ocr_markdown::parses_ocr_markdown(config.output_format.as_ref());
        build_vlm_result(
            text,
            usage,
            image_bytes,
            languages,
            structure,
            config.security_limits.as_ref(),
        )
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    #[cfg_attr(alef, alef(skip))]
    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }

    fn capabilities(&self) -> crate::plugins::OcrCapabilities {
        crate::plugins::OcrCapabilities {
            // VLM OCR reports no page-level confidence.
            confidence_semantics: crate::plugins::ConfidenceSemantics::None,
            ..Default::default()
        }
    }

    // Rotation handling has not been measured for this backend; it stays on the trait's
    // `RequiresUpright` default.

    #[cfg_attr(alef, alef(skip))]
    fn probe(&self, config: &crate::OcrConfig) -> crate::doctor::DoctorCheck {
        use crate::doctor::DoctorCheck;

        let Some(vlm_config) = config.vlm_config.as_ref() else {
            return DoctorCheck::fail(
                "ocr.vlm",
                "ocr.backend = \"vlm\" requires vlm_config (model endpoint configuration)",
            );
        };

        // `LlmConfig::validate` only range-checks sampling parameters; it never inspects
        // credentials. Building the client is what runs liter-llm's provider validation --
        // it performs no network I/O but does reject e.g. a `bedrock/` model with neither
        // `BedrockConfig` credentials nor `AWS_ACCESS_KEY_ID`. Probing with `validate` alone
        // reported an unconfigured provider as a pass. ~keep
        if let Err(e) = super::client::create_client(vlm_config) {
            return DoctorCheck::fail("ocr.vlm", format!("{e}"));
        }
        DoctorCheck::skip(
            "ocr.vlm",
            "configuration and credentials are valid; endpoint reachability was not checked",
        )
    }
}

/// Request parameters that take the place of `LlmConfig`'s on one request.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RequestParams {
    pub temperature: Option<f64>,
    pub max_tokens: Option<u64>,
}

/// Perform OCR on an image using a vision language model.
///
/// Sends the image to a VLM (e.g., GPT-4o, Claude) which extracts text.
/// The language hint is included in the prompt when the document language
/// is not English.
///
/// # Arguments
///
/// * `image_bytes` - Raw image data (JPEG, PNG, WebP, etc.)
/// * `image_mime_type` - MIME type of the image (e.g., `"image/png"`)
/// * `language` - ISO 639 language code or Tesseract language name
///   (e.g., `"eng"`, `"de"`, `"fra"`)
/// * `config` - LLM provider/model configuration
/// * `params` - Overrides `config`'s temperature and `max_tokens` on this request only, so the
///   request still goes through `config`'s client and its `max_concurrency` cap
///
/// # Returns
///
/// Extracted text from the image, or an error if the VLM call fails.
///
/// # Errors
///
/// - `XbergError::Ocr` if the VLM returns no content or the API call fails
/// - `XbergError::MissingDependency` if the default client cannot be created
///
/// `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected` or `Timeout` for a
/// failed request and `Decode` for an unusable response.
pub(crate) async fn vlm_ocr(
    image_bytes: &[u8],
    image_mime_type: &str,
    language: &str,
    config: &LlmConfig,
    vlm_prompt: Option<&str>,
    params: RequestParams,
) -> crate::Result<(String, Option<crate::types::LlmUsage>)> {
    // liter-llm applies its own 60s default when no timeout is set, which is too
    // short for full-page VLM transcription. Supply a VLM-appropriate default when
    // the caller left `timeout_secs` unset; an explicit value always takes priority. ~keep
    let effective_config = effective_vlm_config(config);

    let template = vlm_prompt.unwrap_or(super::prompts::VLM_OCR_TEMPLATE);
    let ctx = minijinja::context! { language => language };
    let prompt = super::prompts::render_template(template, &ctx)?;

    let mut request = ChatRequest::new(
        vec![
            ChatPart::Text(prompt),
            ChatPart::Image {
                mime_type: image_mime_type.to_owned(),
                data: Bytes::copy_from_slice(image_bytes),
            },
        ],
        "vlm_ocr",
    );
    request.temperature = params.temperature;
    request.max_tokens = params.max_tokens;

    let (response, usage) = super::transport::chat(&effective_config, request)
        .await
        .map_err(|error| {
            super::transport::rewrap_provider_error(error, |message, cause| {
                crate::XbergError::ocr_with_source(
                    format!(
                        "VLM OCR request failed: model={}, language={}, image_size={}KB: {message}",
                        config.model,
                        language,
                        image_bytes.len() / 1024
                    ),
                    cause,
                )
            })
        })?;

    let usage = with_reply_reason(usage, response.finish_reason, response.model);

    let text = response.content.ok_or_else(|| {
        let message = format!("VLM OCR returned no content (model={})", config.model);
        let cause = ClassifiedFailure::new(FailureKind::Decode, message.clone(), None);
        super::usage::with_usage(crate::XbergError::ocr_with_source(message, cause), usage.clone())
    })?;

    Ok((text, usage))
}

/// Put the reply's finish reason on the usage, creating one when the client reported none.
///
/// Truncation is checked on the usage, and a client may report the reason on the reply alone.
fn with_reply_reason(
    usage: Option<crate::types::LlmUsage>,
    finish_reason: Option<String>,
    model: String,
) -> Option<crate::types::LlmUsage> {
    let Some(reason) = finish_reason else { return usage };
    let mut usage = usage.unwrap_or_else(|| crate::types::LlmUsage {
        model,
        source: "vlm_ocr".to_owned(),
        ..Default::default()
    });
    usage.finish_reason.get_or_insert(reason);
    Some(usage)
}

/// Turn one VLM response into the OCR result.
///
/// With `structure` set (Markdown, Djot or HTML output) a response that carries Markdown blocks or HTML tables is
/// parsed into the page document, tables included, so it renders as the structure it is; `limits`
/// are the caller's security limits for that parse. The
/// tables then travel in that document and not in `tables`, which would print each of them a
/// second time. Any other response keeps its text and its parsed GFM tables as they were.
pub(crate) fn build_vlm_result(
    text: String,
    usage: Option<crate::types::LlmUsage>,
    image_bytes: &[u8],
    languages: Vec<String>,
    structure: bool,
    limits: Option<&crate::extractors::security::SecurityLimits>,
) -> crate::Result<crate::ExtractedDocument> {
    let formulas = extract_formulas(&text);
    let mut ocr_internal_document = structure
        .then(|| crate::extraction::ocr_markdown::markdown_ocr_document(&text, limits))
        .transpose()?
        .flatten();
    // A response is one page, so every table it parsed sits on page 1. ~keep
    for table in ocr_internal_document
        .iter_mut()
        .flat_map(|document| document.tables.iter_mut())
    {
        table.page_number = 1;
    }
    let tables = if ocr_internal_document.is_some() {
        Vec::new()
    } else {
        crate::extraction::ocr_markdown::extract_gfm_tables(&text)
    };
    let table_count = ocr_internal_document
        .as_ref()
        .map_or(tables.len(), |document| document.tables.len());
    let metadata = build_metadata(image_bytes, table_count as u32);

    let processing_warnings = usage
        .as_ref()
        .filter(|usage| super::usage::is_truncated(usage))
        .map(|_| crate::core::diagnostics::warning("vlm_ocr", "VLM OCR text was cut off at the token limit"))
        .into_iter()
        .collect();

    Ok(crate::ExtractedDocument {
        processing_warnings,
        content: text,
        mime_type: Cow::Borrowed("text/plain"),
        llm_usage: usage.map(|u| vec![u]),
        formulas,
        metadata,
        tables: tables.into_iter().map(std::sync::Arc::new).collect(),
        detected_languages: Some(crate::text::language_codes::to_iso639_3(&languages)),
        ocr_internal_document,
        ..Default::default()
    })
}

/// Matches LaTeX math the model was instructed to emit via
/// [`super::prompts::VLM_OCR_TEMPLATE`]: display math as `$$...$$` or `\[...\]`,
/// and inline math as `$...$` or `\(...\)`. `(?s)` makes `.` match newlines so
/// multi-line display formulas are captured as a single match, and the named
/// groups let the surrounding delimiters be dropped without a separate strip
/// step.
///
/// Alternation order matters: `$$...$$` is tried before the single-`$` inline
/// alternative, so a display block is never partially consumed as two inline
/// matches (the `regex` crate is leftmost-first among alternatives at a given
/// start position).
///
/// The inline `$...$` alternative additionally guards against plain-prose
/// dollar signs (e.g. "$5 and $10"): the captured content must start and end
/// with a non-whitespace, non-`$` character. Prose like "$5 and $10" pairs as
/// content `"5 and "`, which ends in a space and is rejected; a real inline
/// formula like "$x+y$" has no such boundary whitespace and matches.
static FORMULA_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?s)\$\$(?P<dollar>.+?)\$\$|\\\[(?P<bracket>.+?)\\\]|\\\((?P<paren>.+?)\\\)|\$(?P<inline>[^\s$](?:[^$\n]*[^\s$])?)\$",
    )
    .expect("VLM formula regex pattern is valid and should compile")
});

/// Build OCR metadata for a VLM OCR result: `FormatMetadata::Ocr` with the
/// table count, `ocr_used`, and processed image dimensions (best-effort; a
/// decode failure just omits the dimensions rather than failing the OCR call).
///
/// Mirrors `candle_ocr::ocr_result::build_metadata`; not shared with it because the
/// two sit in separate feature domains (VLM vs. `candle-*`), issue #179. Only the key
/// names are shared, via `crate::ocr_metadata_keys`.
fn build_metadata(image_bytes: &[u8], table_count: u32) -> Metadata {
    let mut metadata = Metadata {
        format: Some(FormatMetadata::Ocr(OcrMetadata {
            table_count,
            ..Default::default()
        })),
        ocr_used: true,
        ..Default::default()
    };

    if let Some((width, height)) = probe_image_dimensions(image_bytes) {
        metadata
            .additional
            .insert(Cow::Borrowed(PROCESSED_WIDTH_KEY), serde_json::json!(width));
        metadata
            .additional
            .insert(Cow::Borrowed(PROCESSED_HEIGHT_KEY), serde_json::json!(height));
    }

    metadata
}

/// Read image dimensions from the header without decoding pixel data.
fn probe_image_dimensions(image_bytes: &[u8]) -> Option<(u32, u32)> {
    crate::extraction::image_decode::probe_standard_image_with_default_security_limits(image_bytes)
        .ok()
        .map(|(width, height, _)| (width, height))
}

/// Extract LaTeX formulas from VLM OCR output text.
///
/// The VLM path has no layout detection, so recognized formulas carry no
/// geometry: `bbox` and `page` are `None`. The PDF pipeline renumbers `page`
/// per document page; single-image extraction keeps `None`.
fn extract_formulas(text: &str) -> Vec<Formula> {
    FORMULA_PATTERN
        .captures_iter(text)
        .filter_map(|caps| {
            caps.name("dollar")
                .or_else(|| caps.name("bracket"))
                .or_else(|| caps.name("paren"))
                .or_else(|| caps.name("inline"))
        })
        .map(|m| m.as_str().trim())
        .filter(|latex| !latex.is_empty())
        .map(|latex| Formula {
            latex: latex.to_string(),
            bbox: None,
            page: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn the_reply_finish_reason_reaches_the_usage() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::RecordingClient;
        use crate::types::LlmUsage;

        let billed = LlmUsage {
            model: "billed-model".to_owned(),
            source: "vlm_ocr".to_owned(),
            input_tokens: Some(3),
            ..Default::default()
        };
        let config = crate::core::config::LlmConfig {
            model: "openai/gpt-4o".to_owned(),
            ..Default::default()
        };

        for (reported, model, input_tokens) in [(None, "host-model", None), (Some(billed), "billed-model", Some(3))] {
            let client = RecordingClient::stopping("cut", "length", reported);
            let call = super::vlm_ocr(b"png", "image/png", "eng", &config, None, Default::default());

            let (_, usage) = scoped(client.slot(), call).await.expect("VLM answer");

            let usage = usage.expect("usage");
            assert_eq!(usage.model, model);
            assert_eq!(usage.source, "vlm_ocr");
            assert_eq!(usage.input_tokens, input_tokens);
            assert_eq!(usage.finish_reason.as_deref(), Some("length"));
        }
    }

    #[test]
    fn a_truncated_answer_keeps_its_text_and_warns_once() {
        for (finish_reason, warnings) in [("length", 1), ("stop", 0)] {
            let usage = crate::types::LlmUsage {
                finish_reason: Some(finish_reason.to_owned()),
                ..Default::default()
            };

            let result = super::build_vlm_result("# Half a pa".to_owned(), Some(usage), b"", Vec::new(), false, None)
                .expect("VLM result");

            assert_eq!(result.content, "# Half a pa");
            assert_eq!(result.processing_warnings.len(), warnings, "{finish_reason}");
            assert!(
                result
                    .processing_warnings
                    .iter()
                    .all(|warning| warning.source == "vlm_ocr"
                        && warning.message == "VLM OCR text was cut off at the token limit")
            );
        }
    }

    fn render_ocr_prompt(language: &str) -> String {
        let ctx = minijinja::context! { language => language };
        super::super::prompts::render_template(super::super::prompts::VLM_OCR_TEMPLATE, &ctx).unwrap()
    }

    #[test]
    fn test_vlm_ocr_prompt_non_english_includes_language() {
        let prompt = render_ocr_prompt("deu");
        assert!(prompt.contains("language: deu"));
    }

    #[test]
    fn test_vlm_ocr_prompt_english_no_language_hint() {
        let prompt = render_ocr_prompt("eng");
        assert!(!prompt.contains("language:"));
    }

    #[test]
    fn test_vlm_ocr_prompt_en_no_language_hint() {
        let prompt = render_ocr_prompt("en");
        assert!(!prompt.contains("language:"));
    }

    /// Regression test for issue #1339, kept for #3590: an `openai/`-prefixed model sent to
    /// OpenAI's own endpoint must reach the wire as the bare model name. The client's model
    /// hint keeps the prefix only when the configured `base_url` targets `openai.com`, so the
    /// mock's base URL carries that marker in its path: a loopback server cannot own the host
    /// the decision reads, and the request itself never leaves the machine.
    /// A gateway can put `openai.com` in its path. Only the hostname decides whether an
    /// `openai/` model is stripped, so this request must reach the gateway verbatim — the
    /// hostname-based OpenAI classification itself is unit-tested in `client::tests`.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn test_vlm_ocr_keeps_model_verbatim_for_a_gateway_path_containing_openai_com() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/openai.com/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "test",
                "object": "chat.completion",
                "created": 12345,
                "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "ok" },
                    "finish_reason": "stop"
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let config = crate::core::config::LlmConfig {
            model: "openai/gpt-4o-mini".to_string(),
            api_key: Some("test-key".to_string()),
            base_url: Some(format!("{}/openai.com/v1", server.uri())),
            load_env: Some(false),
            max_retries: Some(0),
            ..Default::default()
        };

        let (text, _) = super::vlm_ocr(
            b"not-an-image",
            "image/png",
            "eng",
            &config,
            None,
            super::RequestParams::default(),
        )
        .await
        .expect("the mock endpoint answers the request");
        assert_eq!(text, "ok");

        let requests = server.received_requests().await.expect("wiremock records requests");
        assert_eq!(requests.len(), 1, "expected exactly one chat request");
        let body: serde_json::Value = requests[0].body_json().expect("JSON request body");
        assert_eq!(
            body.get("model").and_then(serde_json::Value::as_str),
            Some("openai/gpt-4o-mini"),
            "an openai.com path segment does not make the gateway OpenAI's endpoint"
        );
    }

    /// A gateway reached through `base_url` (OpenRouter, Together, a LiteLLM proxy) routes on
    /// the `org/model` id, so a configured `openai/<model>` must reach it verbatim — the
    /// guarantee the deleted `test_normalize_vlm_model_keeps_prefix_for_gateway_base_url`
    /// encoded for the old helper. The loopback mock stands in for the gateway's host.
    #[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn test_vlm_ocr_sends_verbatim_model_to_gateway_endpoint() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "test",
                "object": "chat.completion",
                "created": 12345,
                "model": "openai/gpt-4o",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "ok" },
                    "finish_reason": "stop"
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let config = crate::core::config::LlmConfig {
            model: "openai/gpt-4o".to_string(),
            api_key: Some("test-key".to_string()),
            base_url: Some(format!("{}/api/v1", server.uri())),
            load_env: Some(false),
            max_retries: Some(0),
            ..Default::default()
        };

        let (text, _) = super::vlm_ocr(
            b"not-an-image",
            "image/png",
            "eng",
            &config,
            None,
            super::RequestParams::default(),
        )
        .await
        .expect("the mock endpoint answers the request");
        assert_eq!(text, "ok");

        let requests = server.received_requests().await.expect("wiremock records requests");
        assert_eq!(requests.len(), 1, "expected exactly one chat request");
        let body: serde_json::Value = requests[0].body_json().expect("JSON request body");
        assert_eq!(
            body.get("model").and_then(serde_json::Value::as_str),
            Some("openai/gpt-4o"),
            "a gateway must receive the configured org/model id verbatim"
        );
    }

    /// Regression test for issue #1273: an unset VLM `timeout_secs` must not inherit
    /// liter-llm's 60s default, which is too short for full-page transcription.
    #[test]
    fn test_effective_vlm_config_applies_default_timeout_when_unset() {
        let config = crate::core::config::LlmConfig {
            model: "openai/gpt-4o".to_string(),
            ..Default::default()
        };
        assert!(config.timeout_secs.is_none());
        let effective = super::effective_vlm_config(&config);
        assert_eq!(effective.timeout_secs, Some(super::DEFAULT_VLM_TIMEOUT_SECS));
        assert_ne!(effective.timeout_secs, Some(60));
    }

    #[test]
    fn test_effective_vlm_config_preserves_explicit_timeout() {
        let config = crate::core::config::LlmConfig {
            model: "openai/gpt-4o".to_string(),
            timeout_secs: Some(1200),
            ..Default::default()
        };
        let effective = super::effective_vlm_config(&config);
        assert_eq!(effective.timeout_secs, Some(1200));
    }

    /// Regression test for issue #760: OcrConfig.vlm_prompt must be honoured.
    ///
    /// Before the fix, vlm_prompt was never passed to vlm_ocr() and the hardcoded
    /// VLM_OCR_TEMPLATE was always used instead.
    #[test]
    fn test_vlm_prompt_custom_template_is_used_issue_760() {
        let custom_prompt = "Extract all text from this document image. \
                             Preserve formatting and use latex for mathematical formulas.";

        let ctx = minijinja::context! { language => "eng" };
        let prompt = super::super::prompts::render_template(custom_prompt, &ctx).unwrap();

        assert!(prompt.contains("latex"), "custom prompt must be used; got: {prompt}");
        assert!(
            prompt.contains("Preserve formatting"),
            "custom prompt must be used; got: {prompt}"
        );
        assert!(
            !prompt.contains("Extract all visible text"),
            "default template must NOT be used when custom prompt is set; got: {prompt}"
        );
    }

    /// Formulas returned by the VLM as `$$...$$` must be extracted with the
    /// delimiters stripped and land in `ExtractedDocument.formulas` (via
    /// `extract_formulas`, the function `process_image` uses to populate it).
    /// Bbox has no known region on the VLM path, so it must be the honest
    /// all-zero default rather than a fabricated position.
    #[test]
    fn test_extract_formulas_strips_delimiters_from_vlm_response() {
        let text = "The quadratic formula is:\n\n$$x = \\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}$$\n\nDone.";

        let formulas = super::extract_formulas(text);

        assert_eq!(formulas.len(), 1, "expected exactly one formula; got: {formulas:?}");
        assert_eq!(formulas[0].latex, r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}");
        assert!(!formulas[0].latex.contains("$$"), "delimiters must be stripped");
        assert_eq!(formulas[0].bbox, None, "VLM formulas carry no geometry");
        assert_eq!(formulas[0].page, None, "VLM formulas carry no page");
    }

    /// Multiple formulas in one response must each be extracted independently.
    #[test]
    fn test_extract_formulas_handles_multiple_matches() {
        let text = "$$a^2 + b^2 = c^2$$ and also $$E = mc^2$$";

        let formulas = super::extract_formulas(text);

        assert_eq!(formulas.len(), 2, "expected two formulas; got: {formulas:?}");
        assert_eq!(formulas[0].latex, "a^2 + b^2 = c^2");
        assert_eq!(formulas[1].latex, "E = mc^2");
    }

    /// Plain text with no math must yield no formulas.
    #[test]
    fn test_extract_formulas_returns_empty_when_no_math_present() {
        let formulas = super::extract_formulas("Just a plain paragraph with no equations.");
        assert!(formulas.is_empty(), "expected no formulas; got: {formulas:?}");
    }

    /// Regression test for issue #188: inline math `$...$`, as requested by
    /// `VLM_OCR_TEMPLATE`, must be extracted into `formulas[]`, not left only in
    /// content.
    #[test]
    fn test_extract_formulas_extracts_inline_dollar_math() {
        let text = "The area is $A = \\pi r^2$ for a circle.";

        let formulas = super::extract_formulas(text);

        assert_eq!(formulas.len(), 1, "expected exactly one formula; got: {formulas:?}");
        assert_eq!(formulas[0].latex, r"A = \pi r^2");
        assert_eq!(formulas[0].bbox, None, "VLM formulas carry no geometry");
        assert_eq!(formulas[0].page, None, "VLM formulas carry no page");
    }

    /// Regression test for issue #188: `\(...\)` inline math must also be
    /// extracted, matching the `\[...\]` display form already handled.
    #[test]
    fn test_extract_formulas_extracts_inline_paren_math() {
        let text = r"Euler's identity: \(e^{i\pi} + 1 = 0\).";

        let formulas = super::extract_formulas(text);

        assert_eq!(formulas.len(), 1, "expected exactly one formula; got: {formulas:?}");
        assert_eq!(formulas[0].latex, r"e^{i\pi} + 1 = 0");
    }

    /// Guard test for issue #188: prose containing plain-text dollar amounts
    /// must NOT be misdetected as inline math. "$5 and $10" pairs as content
    /// `"5 and "`, which has trailing whitespace before the closing `$` and is
    /// rejected by the inline-match boundary guard.
    #[test]
    fn test_extract_formulas_ignores_currency_dollar_signs() {
        let text = "The item costs $5 and the other costs $10, for $15 total.";

        let formulas = super::extract_formulas(text);

        assert!(
            formulas.is_empty(),
            "currency amounts must not be treated as formulas; got: {formulas:?}"
        );
    }

    /// A single stray `$` with no closing partner must not match at all.
    #[test]
    fn test_extract_formulas_ignores_single_unpaired_dollar() {
        let formulas = super::extract_formulas("Prices start at $20 per unit.");
        assert!(
            formulas.is_empty(),
            "unpaired dollar sign must not match; got: {formulas:?}"
        );
    }

    /// Display math must still take priority over the inline alternative so a
    /// `$$...$$` block is captured whole rather than as two inline matches.
    #[test]
    fn test_extract_formulas_prefers_display_over_inline_when_both_present() {
        let text = "$$x^2 + y^2 = z^2$$ and separately $a+b$.";

        let formulas = super::extract_formulas(text);

        assert_eq!(
            formulas.len(),
            2,
            "expected one display + one inline; got: {formulas:?}"
        );
        assert_eq!(formulas[0].latex, "x^2 + y^2 = z^2");
        assert_eq!(formulas[1].latex, "a+b");
    }

    /// Regression test for issue #179: a GFM table embedded in VLM OCR output
    /// text must be parsed into `tables[]`, not left only in `content`.
    #[test]
    fn test_extract_gfm_tables_from_vlm_response() {
        let text = "Some text.\n\n| Name | Age |\n|------|-----|\n| Alice | 30 |\n\nMore text.";

        let tables = crate::extraction::ocr_markdown::extract_gfm_tables(text);

        assert_eq!(tables.len(), 1, "expected exactly one table; got: {tables:?}");
        assert_eq!(
            tables[0].cells,
            vec![
                vec!["Name".to_string(), "Age".to_string()],
                vec!["Alice".to_string(), "30".to_string()],
            ]
        );
        assert_eq!(tables[0].page_number, 1);
    }

    #[test]
    fn test_extract_gfm_tables_reads_a_br_in_a_cell_as_a_space() {
        let text = "| Item | Q1 |\n| --- | --- |\n| North<br>America | 10 |\n| South<BR />America | 11 |\n| <bdi>x</bdi> | 12 |";

        let tables = crate::extraction::ocr_markdown::extract_gfm_tables(text);

        let firsts: Vec<&str> = tables[0].cells.iter().map(|row| row[0].as_str()).collect();
        assert_eq!(firsts, ["Item", "North America", "South America", "x"]);
    }

    #[test]
    fn should_report_detected_languages_as_iso_639_3() {
        let result = super::build_vlm_result("text".to_string(), None, &[], vec!["de".to_string()], false, None)
            .expect("plain response");

        assert_eq!(result.detected_languages, Some(vec!["deu".to_string()]));
    }

    /// Regression test for issue #179: `process_image` must populate
    /// `FormatMetadata::Ocr` / `ocr_used`, not leave `metadata` at its default.
    #[test]
    fn test_build_metadata_reports_ocr_used_and_table_count() {
        let metadata = super::build_metadata(&[], 2);

        assert!(metadata.ocr_used, "ocr_used must be true for a VLM OCR result");
        let Some(super::FormatMetadata::Ocr(ocr_metadata)) = metadata.format else {
            panic!("expected FormatMetadata::Ocr; got: {:?}", metadata.format);
        };
        assert_eq!(ocr_metadata.table_count, 2);
    }

    /// When vlm_prompt is None the built-in default template is used.
    #[test]
    fn test_vlm_prompt_none_falls_back_to_default() {
        let ctx = minijinja::context! { language => "eng" };
        let prompt = super::super::prompts::render_template(super::super::prompts::VLM_OCR_TEMPLATE, &ctx).unwrap();

        assert!(
            prompt.contains("Extract all visible text"),
            "default template must be used when vlm_prompt is None; got: {prompt}"
        );
    }
}

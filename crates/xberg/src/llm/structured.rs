//! Structured data extraction using LLM-based schema-guided generation.
//!
//! Uses liter-llm's JSON schema response format to extract structured data
//! from document content. The LLM is constrained to produce output conforming
//! to the caller's JSON schema.

use crate::core::config::LlmConfig;
use crate::core::config::llm::StructuredExtractionConfig;
use crate::engine::seams::{ChatPart, ChatRequest, ChatResponseFormat};
use crate::error::{ClassifiedFailure, FailureKind};
use crate::types::LlmUsage;
use crate::utils::fence;
use serde_json::Value;

const MAX_PROVIDER_SCHEMA_NAME_LENGTH: usize = 64;

/// A JSON reply that stopped at the token limit is incomplete, even when what arrived parses.
fn cut_off_error(source: &str, model: &str) -> crate::XbergError {
    decode_error(format!(
        "LLM answer was cut off at the token limit ({source}, model={model})"
    ))
}

/// A `Parsing` error for a provider response that arrived but does not hold the expected content.
fn decode_error(message: String) -> crate::XbergError {
    let cause = ClassifiedFailure::new(FailureKind::Decode, message.clone(), None);
    crate::XbergError::parsing_with_source(message, cause)
}

/// Send a free-form prompt to the configured LLM with a JSON-schema response
/// constraint and return the parsed JSON value plus captured usage.
///
/// This is the shared helper used by LLM-backed post-processors (page
/// classification, LLM-driven NER, etc.) that need structured output but do not
/// want to depend on [`StructuredExtractionConfig`]'s schema/prompt machinery.
///
/// # Arguments
///
/// * `llm_config` — provider/model configuration.
/// * `prompt` — fully-rendered user prompt (no Jinja substitution performed).
/// * `schema_name` — name for the JSON schema (passed to providers that
///   distinguish multiple structured outputs).
/// * `schema` — the JSON schema the LLM is required to obey.
/// * `source` — label used for the returned [`LlmUsage`] entry.
///
/// # Errors
///
/// Returns a validation error, before any request, when `schema` cannot be compiled offline.
/// Returns an error if the LLM client cannot be constructed, the request fails,
/// the response contains no content, the response was cut off at the token limit, is not
/// parseable JSON, or does not match `schema`. `failure_kind()` on the error is `Transport`,
/// `RateLimited`, `Rejected` or `Timeout` for a failed request and `Decode` for an unusable response.
/// Usage from a decoded response is available through [`super::usage::usage_from_error`].
///
/// The request goes to the default client, also during an extraction of an engine with an
/// injected [`LlmClient`](crate::engine::seams::LlmClient).
#[cfg_attr(alef, alef(skip))]
pub async fn complete_with_json_schema(
    llm_config: &LlmConfig,
    prompt: &str,
    schema_name: &str,
    schema: &Value,
    source: &str,
) -> crate::Result<(Value, Option<LlmUsage>)> {
    let request = JsonRequest {
        system: None,
        prompt,
        schema_name,
        description: None,
        schema,
        reply_schema: None,
        strict: false,
        source,
    };
    super::transport::detached(complete_json(llm_config, request)).await
}

/// One JSON-schema-constrained request, as [`complete_json`] sends it.
pub(crate) struct JsonRequest<'a> {
    /// Instructions sent as a system message.
    pub system: Option<&'a str>,
    /// The user message.
    pub prompt: &'a str,
    pub schema_name: &'a str,
    pub description: Option<&'a str>,
    pub schema: &'a Value,
    /// The schema the reply is checked against when it accepts more than the one sent.
    pub reply_schema: Option<&'a Value>,
    pub strict: bool,
    pub source: &'a str,
}

/// [`complete_with_json_schema`] through the running operation's client, with a system message, the
/// schema description and the provider's `strict` flag.
pub(crate) async fn complete_json(
    llm_config: &LlmConfig,
    request_spec: JsonRequest<'_>,
) -> crate::Result<(Value, Option<LlmUsage>)> {
    let JsonRequest {
        system,
        prompt,
        schema_name,
        description,
        schema,
        reply_schema,
        strict,
        source,
    } = request_spec;

    let validator = compile_schema(
        reply_schema.unwrap_or(schema).clone(),
        format!("invalid JSON schema for the LLM request ({source})"),
    )
    .await?;

    let mut request = ChatRequest::new(vec![ChatPart::Text(prompt.to_owned())], source);
    request.system = system.map(str::to_owned);
    request.response_format = ChatResponseFormat::JsonSchema {
        name: schema_name.to_owned(),
        description: description.map(str::to_owned),
        schema: schema.clone(),
        strict,
    };

    let (response, usage) = super::transport::chat(llm_config, request).await.map_err(|error| {
        super::transport::rewrap_provider_error(error, |message, cause| {
            crate::XbergError::parsing_with_source(
                format!("LLM JSON-schema request failed ({source}): {message}"),
                cause,
            )
        })
    })?;

    if super::usage::is_token_limit(response.finish_reason.as_deref()) {
        return Err(super::usage::with_usage(
            cut_off_error(source, &llm_config.model),
            usage,
        ));
    }

    let text = response.content.ok_or_else(|| {
        super::usage::with_usage(
            decode_error(format!(
                "LLM JSON-schema response ({source}) returned no content (model={}, {} choices)",
                llm_config.model, response.choice_count
            )),
            usage.clone(),
        )
    })?;

    let cleaned = strip_markdown_fence(&text);
    let value = serde_json::from_str(cleaned).map_err(|e| {
        super::usage::with_usage(
            decode_error(format!(
                "LLM JSON-schema response ({source}) returned invalid JSON (model={}) at line {}, column {}",
                llm_config.model,
                e.line(),
                e.column()
            )),
            usage.clone(),
        )
    })?;

    let mismatch = format!(
        "LLM JSON-schema response ({source}) does not match the schema (model={})",
        llm_config.model
    );
    let value = validate_reply(value, validator, mismatch)
        .await
        .map_err(|error| super::usage::with_usage(error, usage.clone()))?;

    Ok((value, usage))
}

// ~keep Preserve caller labels, prompts and schema references; canonicalize only the transport identifier.
pub(crate) fn provider_schema_name(name: &str) -> String {
    let is_allowed = |character: char| character.is_ascii_alphanumeric() || matches!(character, '_' | '-');
    let trimmed = name.trim_matches(|character| !is_allowed(character));
    let mut normalized = String::with_capacity(trimmed.len().min(MAX_PROVIDER_SCHEMA_NAME_LENGTH));
    let mut in_invalid_run = false;
    for character in trimmed.chars() {
        if normalized.len() == MAX_PROVIDER_SCHEMA_NAME_LENGTH {
            break;
        }
        if is_allowed(character) {
            normalized.push(character);
            in_invalid_run = false;
        } else if !in_invalid_run {
            normalized.push('_');
            in_invalid_run = true;
        }
    }
    if normalized.is_empty() {
        StructuredExtractionConfig::default_schema_name()
    } else {
        normalized
    }
}

/// Strip ```json ... ``` markdown code fences some providers wrap JSON in.
fn strip_markdown_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim);
    stripped.unwrap_or(trimmed)
}

/// Strip JSON Schema fields that some providers don't support.
///
/// ~keep `additionalProperties` is rejected by Gemini but required by native JSON
/// schema output in OpenAI and Anthropic. Strip it only for Google providers.
pub(crate) fn sanitize_schema_for_provider(schema: &Value, model: &str) -> Value {
    let needs_strip =
        model.starts_with("gemini/") || model.starts_with("google_ai/") || model.starts_with("vertex_ai/");

    if needs_strip {
        strip_additional_properties(schema)
    } else {
        schema.clone()
    }
}

fn strip_additional_properties(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut cleaned = serde_json::Map::new();
            for (key, value) in map {
                if key == "additionalProperties" {
                    continue;
                }
                cleaned.insert(key.clone(), strip_additional_properties(value));
            }
            Value::Object(cleaned)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(strip_additional_properties).collect()),
        other => other.clone(),
    }
}

/// Extract structured data from document content using an LLM with JSON schema.
///
/// Sends the document content to the configured LLM with a JSON schema constraint,
/// validating the returned data locally when strict mode is enabled.
///
/// # Arguments
///
/// * `content` - The extracted document text to send to the LLM.
/// * `config` - Structured extraction configuration including schema and LLM settings.
///
/// # Returns
///
/// A `serde_json::Value`, validated against the original schema in strict mode.
///
/// # Errors
///
/// Returns an error if:
/// - No schema is set.
/// - The LLM client cannot be created (invalid provider/credentials).
/// - The LLM request fails (network, rate-limit, etc.).
/// - The LLM response was cut off at the token limit or cannot be parsed as valid JSON.
/// - In strict mode, the schema cannot be compiled offline or the output fails validation.
///
/// `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected` or `Timeout` for a
/// failed request and `Decode` for an unusable response.
pub(crate) async fn extract_structured(
    content: &str,
    config: &StructuredExtractionConfig,
) -> crate::Result<(serde_json::Value, Option<crate::types::LlmUsage>)> {
    let validator = compile_strict_schema(config).await?;

    let request = build_structured_request(content, config)?;

    let (response, usage) = super::transport::chat(&config.llm, request).await.map_err(|error| {
        super::transport::rewrap_provider_error(error, |message, cause| {
            crate::XbergError::parsing_with_source(
                format!("LLM structured extraction request failed: {message}"),
                cause,
            )
        })
    })?;

    if super::usage::is_token_limit(response.finish_reason.as_deref()) {
        return Err(super::usage::with_usage(
            cut_off_error("structured_extraction", &config.llm.model),
            usage,
        ));
    }

    let text = response.content.ok_or_else(|| {
        super::usage::with_usage(
            decode_error(format!(
                "LLM structured extraction returned no content (model={}, {} choices)",
                config.llm.model, response.choice_count
            )),
            usage.clone(),
        )
    })?;

    let cleaned = strip_markdown_fence(&text);

    let value = serde_json::from_str(cleaned).map_err(|e| {
        super::usage::with_usage(
            decode_error(format!(
                "LLM structured extraction returned invalid JSON at line {}, column {}",
                e.line(),
                e.column()
            )),
            usage.clone(),
        )
    })?;

    let value = match validator {
        Some(validator) => validate_reply(
            value,
            validator,
            "LLM structured extraction schema validation failed".to_owned(),
        )
        .await
        .map_err(|error| super::usage::with_usage(error, usage.clone()))?,
        None => value,
    };

    Ok((value, usage))
}

pub(crate) fn require_content_placeholder(prompt: &str) -> crate::Result<()> {
    super::prompts::require_document_variable(prompt, "structured_extraction.prompt", "content")
}

/// A custom prompt is sent as one user message. The default template renders to the system message
/// and the delimited document is the user message.
fn build_structured_request(content: &str, config: &StructuredExtractionConfig) -> crate::Result<ChatRequest> {
    if let Some(prompt) = config.prompt.as_deref() {
        require_content_placeholder(prompt)?;
    }

    let template = config
        .prompt
        .as_deref()
        .unwrap_or(super::prompts::STRUCTURED_EXTRACTION_TEMPLATE);

    let schema_json = serde_json::to_string_pretty(&config.schema)
        .map_err(|e| crate::XbergError::validation(format!("Failed to serialize schema for prompt: {e}")))?;

    let ctx = minijinja::context! {
        content => content,
        schema => schema_json,
        schema_name => &config.schema_name,
        schema_description => config.schema_description.as_deref().unwrap_or(""),
    };

    let rendered = super::prompts::render_template(template, &ctx)?;
    let (system, user) = match config.prompt {
        Some(_) => (None, rendered),
        None => (Some(fence::instructions(&rendered)), fence::fenced("DOCUMENT", content)),
    };

    let mut request = ChatRequest::new(vec![ChatPart::Text(user)], "structured_extraction");
    request.system = system;
    request.response_format = ChatResponseFormat::JsonSchema {
        name: config.schema_name.clone(),
        description: config.schema_description.clone(),
        schema: config.schema.clone(),
        strict: config.strict,
    };

    Ok(request)
}

async fn compile_strict_schema(config: &StructuredExtractionConfig) -> crate::Result<Option<jsonschema::Validator>> {
    if config.schema.is_null() {
        return Err(crate::XbergError::validation(
            "structured_extraction.schema must be set to a JSON schema".to_owned(),
        ));
    }
    if !config.strict {
        return Ok(None);
    }
    compile_schema(config.schema.clone(), "invalid structured extraction schema".to_owned())
        .await
        .map(Some)
}

/// Compile `schema` without resolving remote or file references.
///
/// The validator's own message is left out of the error: it can quote the schema.
async fn compile_schema(schema: Value, invalid: String) -> crate::Result<jsonschema::Validator> {
    tokio::task::spawn_blocking(move || {
        jsonschema::options()
            .offline()
            .build(&schema)
            .map_err(|_| crate::XbergError::validation(invalid))
    })
    .await
    .map_err(|_| crate::XbergError::parsing("JSON schema compilation task failed".to_owned()))?
}

async fn validate_reply(value: Value, validator: jsonschema::Validator, mismatch: String) -> crate::Result<Value> {
    tokio::task::spawn_blocking(move || {
        if validator.is_valid(&value) {
            Ok(value)
        } else {
            Err(decode_error(mismatch))
        }
    })
    .await
    .map_err(|_| crate::XbergError::parsing("JSON schema validation task failed".to_owned()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_missing_schema_is_rejected_before_the_request() {
        for strict in [false, true] {
            let config = StructuredExtractionConfig {
                strict,
                ..Default::default()
            };
            let error = extract_structured("text", &config).await.unwrap_err();
            assert!(
                matches!(&error, crate::XbergError::Validation { message, .. }
                    if message == "structured_extraction.schema must be set to a JSON schema"),
                "strict={strict}: {error}"
            );
        }
    }

    fn integer_total_request(schema: &Value) -> JsonRequest<'_> {
        JsonRequest {
            system: None,
            prompt: "Total?",
            schema_name: "total",
            description: None,
            schema,
            reply_schema: None,
            strict: false,
            source: "test",
        }
    }

    fn integer_total_schema() -> Value {
        json!({"type": "object", "properties": {"n": {"type": "integer"}}, "required": ["n"]})
    }

    fn counted_usage() -> LlmUsage {
        LlmUsage {
            model: "host-model".to_owned(),
            source: "test".to_owned(),
            input_tokens: Some(11),
            output_tokens: Some(4),
            total_tokens: Some(15),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_reply_outside_the_schema_is_an_error_that_keeps_its_usage() {
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::stopping(r#"{"n":"private reply"}"#, "stop", Some(counted_usage()));
        let schema = integer_total_schema();
        let config = LlmConfig {
            model: "openai/gpt-4o-mini".to_owned(),
            ..Default::default()
        };

        let error =
            crate::llm::transport::scoped(client.slot(), complete_json(&config, integer_total_request(&schema)))
                .await
                .expect_err("a string is not an integer");

        assert_eq!(
            error.to_string(),
            "Parsing error: LLM JSON-schema response (test) does not match the schema (model=openai/gpt-4o-mini)"
        );
        assert_eq!(error.failure_kind(), Some(FailureKind::Decode));
        let usage = crate::llm::usage::usage_from_error(&error).expect("usage of the rejected reply");
        assert_eq!(
            (usage.input_tokens, usage.output_tokens, usage.total_tokens),
            (Some(11), Some(4), Some(15))
        );
        assert_eq!(client.sources(), ["test"]);
    }

    #[tokio::test]
    async fn a_truncated_reply_is_an_error_even_when_it_parses() {
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::stopping(r#"{"n":1}"#, "length", Some(counted_usage()));
        let schema = integer_total_schema();
        let structured = StructuredExtractionConfig {
            schema: schema.clone(),
            llm: LlmConfig {
                model: "openai/gpt-4o-mini".to_owned(),
                ..Default::default()
            },
            ..Default::default()
        };

        let (json, extraction) = crate::llm::transport::scoped(client.slot(), async {
            (
                complete_json(&structured.llm, integer_total_request(&schema)).await,
                extract_structured("text", &structured).await,
            )
        })
        .await;

        for (error, source) in [(json, "test"), (extraction, "structured_extraction")] {
            let error = error.expect_err("the reply was cut off");
            assert_eq!(
                error.to_string(),
                format!(
                    "Parsing error: LLM answer was cut off at the token limit ({source}, model=openai/gpt-4o-mini)"
                )
            );
            assert_eq!(error.failure_kind(), Some(FailureKind::Decode));
            let usage = crate::llm::usage::usage_from_error(&error).expect("usage of the cut reply");
            assert_eq!(usage.total_tokens, Some(15));
        }
    }

    #[tokio::test]
    async fn a_schema_that_does_not_compile_is_rejected_before_the_request() {
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::new("{}");
        let schema = json!({"type": "not-a-type"});

        let error = crate::llm::transport::scoped(
            client.slot(),
            complete_json(&LlmConfig::default(), integer_total_request(&schema)),
        )
        .await
        .expect_err("the schema is invalid");

        assert!(
            matches!(&error, crate::XbergError::Validation { message, .. }
                if message == "invalid JSON schema for the LLM request (test)"),
            "{error}"
        );
        assert!(client.sources().is_empty());
    }

    #[test]
    fn test_sanitize_schema_strips_for_google_providers() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "nested": {
                    "type": "object",
                    "properties": { "x": { "type": "integer" } },
                    "additionalProperties": false
                }
            },
            "required": ["name"],
            "additionalProperties": false
        });

        for model in [
            "gemini/gemini-2.5-flash",
            "google_ai/gemini-2.5-flash",
            "vertex_ai/gemini-2.5-flash",
        ] {
            let sanitized = sanitize_schema_for_provider(&schema, model);
            assert!(sanitized.get("additionalProperties").is_none(), "model={model}");
            assert!(
                sanitized["properties"]["nested"].get("additionalProperties").is_none(),
                "model={model}"
            );
            assert_eq!(sanitized["type"], "object", "model={model}");
            assert_eq!(sanitized["required"], json!(["name"]), "model={model}");
        }
    }

    #[test]
    fn test_sanitize_schema_preserves_for_openai() {
        let schema = json!({
            "type": "object",
            "properties": { "a": { "type": "string" } },
            "required": ["a"],
            "additionalProperties": false
        });

        let sanitized = sanitize_schema_for_provider(&schema, "openai/gpt-4o");
        assert_eq!(sanitized, schema);
    }

    #[test]
    fn test_sanitize_schema_preserves_for_anthropic_native_structured_output() {
        let schema = json!({
            "type": "object",
            "properties": {
                "name": { "type": "string" },
                "nested": {
                    "type": "object",
                    "properties": { "x": { "type": "integer" } },
                    "additionalProperties": false
                }
            },
            "required": ["name"],
            "additionalProperties": false
        });

        let sanitized = sanitize_schema_for_provider(&schema, "anthropic/claude-haiku-4-5-20251001");
        assert_eq!(sanitized, schema);
    }
}

//! Per-page LLM classification driver.
//!
//! Iterates the page boundaries attached to the extraction result, renders a
//! Minijinja prompt for each page, and asks the configured LLM to return a
//! single-label or multi-label classification using
//! [`crate::llm::structured::complete_with_json_schema`].

use std::future::Future;

use serde_json::{Value, json};

use crate::core::config::PageClassificationConfig;
use crate::types::classification::{ClassificationLabel, PageClassification};
use crate::types::{ExtractedDocument, LlmUsage};

/// Default Jinja2 template used when `PageClassificationConfig::prompt_template`
/// is `None`. Variables: `labels` (joined comma-separated list), `page_text`,
/// `multi_label` (bool).
pub const DEFAULT_CLASSIFICATION_TEMPLATE: &str = "\
You are a precise document classification system. Classify the page text below \
using ONLY labels from this list: {{ labels }}.

{% if multi_label %}Return every label that applies. Order is not significant.\
{% else %}Return the single best label if one fits.{% endif %}

Page text:
{{ page_text }}

Respond as JSON that matches the provided schema. Do not invent labels not in \
the list. If no label fits, \
{% if multi_label %}return `{\"labels\":[]}`.\
{% else %}return `{\"label\":null}` without a `confidence` field.{% endif %}";

/// Build the JSON schema the LLM is constrained to obey.
///
/// Single-label responses require a label field, with `null` indicating no match.
/// Multi-label responses use an empty `labels` array for no match.
fn build_schema(labels: &[String], multi_label: bool) -> Value {
    let taxonomy = json!({ "type": "string", "enum": labels });
    let mut confidence = json!({ "type": "number", "minimum": 0.0, "maximum": 1.0 });
    let label = if multi_label {
        taxonomy
    } else {
        confidence["description"] = json!("Omit when label is null.");
        json!({ "anyOf": [taxonomy, { "type": "null" }] })
    };
    let label_object = json!({
        "type": "object",
        "properties": {
            "label": label,
            "confidence": confidence,
        },
        "required": ["label"],
        "additionalProperties": false,
    });

    if multi_label {
        json!({
            "type": "object",
            "properties": {
                "labels": {
                    "type": "array",
                    "items": label_object,
                },
            },
            "required": ["labels"],
            "additionalProperties": false,
        })
    } else {
        label_object
    }
}

/// Slice `content` on the supplied byte boundaries and return `(page_number, text)` tuples.
///
/// Defensively clamps each boundary to the next valid `char` boundary so that a
/// page boundary computed mid-codepoint cannot trigger a slice panic. In
/// practice extractors emit boundaries on line ends, so this is a safety net.
fn split_pages<'a>(content: &'a str, boundaries: &[crate::types::page::PageBoundary]) -> Vec<(u32, &'a str)> {
    let len = content.len();
    boundaries
        .iter()
        .filter_map(|b| {
            let start = clamp_to_char_boundary_floor(content, b.byte_start.min(len));
            let end = clamp_to_char_boundary_floor(content, b.byte_end.min(len));
            if end <= start {
                return None;
            }
            Some((b.page_number, &content[start..end]))
        })
        .collect()
}

/// Round `offset` down to the nearest `char` boundary in `content`. Returns
/// `offset` unchanged when it already is one (or equals `content.len()`).
fn clamp_to_char_boundary_floor(content: &str, mut offset: usize) -> usize {
    while offset > 0 && !content.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Convert the parsed LLM JSON into a [`PageClassification`] entry.
fn parse_response(page_number: u32, value: &Value, multi_label: bool) -> PageClassification {
    let mut labels = Vec::new();
    if multi_label {
        if let Some(arr) = value.get("labels").and_then(|v| v.as_array()) {
            for entry in arr {
                if let Some(label) = entry.get("label").and_then(|v| v.as_str()) {
                    labels.push(ClassificationLabel {
                        label: label.to_string(),
                        confidence: entry.get("confidence").and_then(|v| v.as_f64()).map(|f| f as f32),
                    });
                }
            }
        }
    } else if let Some(label) = value.get("label").and_then(|v| v.as_str()) {
        labels.push(ClassificationLabel {
            label: label.to_string(),
            confidence: value.get("confidence").and_then(|v| v.as_f64()).map(|f| f as f32),
        });
    }
    PageClassification { page_number, labels }
}

/// Resolve the page chunks the classifier should operate on. When the
/// extraction has no page boundary metadata, the whole content is treated as a
/// single page (`page_number = 1`).
fn page_slices(result: &ExtractedDocument) -> Vec<(u32, &str)> {
    let boundaries = result.metadata.pages.as_ref().and_then(|p| p.boundaries.as_deref());

    match boundaries {
        Some(b) if !b.is_empty() => split_pages(&result.content, b),
        _ => {
            if result.content.is_empty() {
                Vec::new()
            } else {
                vec![(1, result.content.as_str())]
            }
        }
    }
}

/// Pre-rendered classification context shared across one or more pages.
///
/// Building this once and threading it through `classify_one` avoids
/// re-joining label lists / re-building the JSON schema per page when the
/// caller drives `classify_pages` in a loop.
pub struct ClassifyContext<'a> {
    /// Rendered prompt template (default or user-provided).
    pub template: &'a str,
    /// Pre-joined comma-separated label list used in the rendered prompt.
    pub labels_joined: String,
    /// JSON schema describing the model's expected output shape.
    pub schema: Value,
    /// Stable schema identifier for the active single- or multi-label mode.
    pub schema_name: &'static str,
}

impl<'a> ClassifyContext<'a> {
    /// Build a reusable classification context for the supplied configuration.
    pub fn new(config: &'a PageClassificationConfig) -> Self {
        let template = config
            .prompt_template
            .as_deref()
            .unwrap_or(DEFAULT_CLASSIFICATION_TEMPLATE);
        let labels_joined = config.labels.join(", ");
        let schema = build_schema(&config.labels, config.multi_label);
        let schema_name = if config.multi_label {
            "page_classification_multi"
        } else {
            "page_classification_single"
        };
        Self {
            template,
            labels_joined,
            schema,
            schema_name,
        }
    }

    fn render_prompt(&self, text: &str, multi_label: bool) -> crate::Result<String> {
        let context = minijinja::context! {
            labels => &self.labels_joined,
            page_text => text,
            multi_label,
        };
        crate::llm::prompts::render_template(self.template, &context)
    }
}

/// Classify a single text snippet (one page or a standalone document body)
/// and return its labels plus the LLM call's usage record, if any.
#[cfg_attr(alef, alef(skip))]
pub async fn classify_one(
    text: &str,
    ctx: &ClassifyContext<'_>,
    config: &PageClassificationConfig,
) -> crate::Result<(Vec<ClassificationLabel>, Option<LlmUsage>)> {
    let prompt = ctx.render_prompt(text, config.multi_label)?;
    complete_classification(&prompt, ctx.schema_name, &ctx.schema, config).await
}

async fn complete_classification(
    prompt: &str,
    schema_name: &str,
    schema: &Value,
    config: &PageClassificationConfig,
) -> crate::Result<(Vec<ClassificationLabel>, Option<LlmUsage>)> {
    let (value, usage) = crate::llm::structured::complete_with_json_schema(
        &config.llm,
        prompt,
        schema_name,
        schema,
        "page_classification",
    )
    .await?;

    let parsed = parse_response(0, &value, config.multi_label);
    Ok((parsed.labels, usage))
}

/// Run page classification against an extraction result.
///
/// Mutates `result.page_classifications` with one entry per non-empty page and
/// appends every LLM call's usage to `result.llm_usage`.
///
/// # Errors
///
/// Returns the first error encountered when rendering the prompt or calling the
/// LLM. Partially produced classifications are discarded so callers do not see
/// a half-populated vector.
pub async fn classify_pages(result: &mut ExtractedDocument, config: &PageClassificationConfig) -> crate::Result<()> {
    if config.labels.is_empty() {
        return Err(crate::XbergError::validation(
            "PageClassificationConfig.labels must contain at least one entry",
        ));
    }

    let pages = page_slices(result);
    if pages.is_empty() {
        return Ok(());
    }

    let ctx = ClassifyContext::new(config);
    let mut classifications: Vec<PageClassification> = Vec::with_capacity(pages.len());
    let mut usages: Vec<LlmUsage> = Vec::new();

    for (page_number, page_text) in pages {
        let (labels, usage) = classify_one(page_text, &ctx, config).await?;
        classifications.push(PageClassification { page_number, labels });
        if let Some(u) = usage {
            usages.push(u);
        }
    }

    if !classifications.is_empty() {
        result.page_classifications = Some(classifications);
    }
    if !usages.is_empty() {
        result.llm_usage.get_or_insert_with(Vec::new).extend(usages);
    }

    Ok(())
}

/// The rendered prompt and response schema for a single classification call.
#[cfg_attr(alef, alef(skip))]
pub struct PreparedTextClassification {
    prompt: String,
    schema_name: &'static str,
    response_schema: Value,
}

impl PreparedTextClassification {
    /// Prompt to send to the caller's provider.
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Stable identifier for the selected response schema.
    pub const fn schema_name(&self) -> &'static str {
        self.schema_name
    }

    /// JSON schema for validating the provider's structured reply.
    ///
    /// For strict reply validation, accept a single-label abstention as `{"label":null}` with no
    /// confidence field. The schema permits optional confidence independently of the label.
    /// A multi-label abstention is `{"labels":[]}`.
    pub const fn response_schema(&self) -> &Value {
        &self.response_schema
    }
}

/// Prepare a whole-document classification request without creating an LLM client.
///
/// The caller owns provider selection, the exchange, and validation of the reply.
/// Empty input with a valid label list produces no request.
///
/// # Errors
///
/// Returns an error when the label list is empty or the prompt template cannot be rendered.
#[cfg_attr(alef, alef(skip))]
pub fn prepare_text_classification(
    text: &str,
    config: &PageClassificationConfig,
) -> crate::Result<Option<PreparedTextClassification>> {
    if config.labels.is_empty() {
        return Err(crate::XbergError::validation(
            "PageClassificationConfig.labels must contain at least one entry",
        ));
    }
    if text.is_empty() {
        return Ok(None);
    }

    let context = ClassifyContext::new(config);
    let prompt = context.render_prompt(text, config.multi_label)?;
    Ok(Some(PreparedTextClassification {
        prompt,
        schema_name: context.schema_name,
        response_schema: context.schema,
    }))
}

/// Prepare and complete one classification request using a caller-owned exchange.
///
/// The callback receives the rendered prompt and schema and runs once when preparation
/// produces a request. Empty input returns None. Xberg returns the callback's text and
/// usage without parsing the reply, allowing the caller to validate it independently.
///
/// # Errors
///
/// Propagates callback errors unchanged and converts preparation errors through From.
#[cfg_attr(alef, alef(skip))]
pub async fn complete_text_classification_with<F, Fut, E>(
    text: &str,
    config: &PageClassificationConfig,
    complete: F,
) -> Result<Option<(String, Option<LlmUsage>)>, E>
where
    F: FnOnce(PreparedTextClassification) -> Fut,
    Fut: Future<Output = Result<(String, Option<LlmUsage>), E>>,
    E: From<crate::XbergError>,
{
    match prepare_text_classification(text, config)? {
        Some(prepared) => complete(prepared).await.map(Some),
        None => Ok(None),
    }
}

/// Classify a single piece of text without requiring an `ExtractedDocument`.
///
/// Use this when the caller already has plain text (e.g. a RAG ingest pipeline
/// receiving documents off a queue) and wants a label list back without
/// manufacturing extractor-side metadata.
///
/// # Errors
///
/// Same as [`classify_pages`]: a validation error when `config.labels` is empty,
/// or any error returned by prompt rendering or the underlying LLM call.
pub async fn classify_text(text: &str, config: &PageClassificationConfig) -> crate::Result<Vec<ClassificationLabel>> {
    let Some(prepared) = prepare_text_classification(text, config)? else {
        return Ok(Vec::new());
    };
    let (labels, _usage) = complete_classification(
        prepared.prompt(),
        prepared.schema_name(),
        prepared.response_schema(),
        config,
    )
    .await?;
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifying_text_prepares_exact_prompt_and_schema_without_provider_config() {
        let single = PageClassificationConfig {
            labels: vec!["invoice".to_owned(), "メモ".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm: crate::LlmConfig {
                model: String::new(),
                base_url: Some("invalid provider URL".to_owned()),
                ..Default::default()
            },
        };
        let single_schema = json!({
            "type": "object",
            "properties": {
                "label": { "anyOf": [
                    { "type": "string", "enum": ["invoice", "メモ"] },
                    { "type": "null" },
                ] },
                "confidence": {
                    "type": "number", "minimum": 0.0, "maximum": 1.0, "description": "Omit when label is null.",
                },
            },
            "required": ["label"],
            "additionalProperties": false,
        });
        let prepared = prepare_text_classification("Invoice {{ text }}.", &single)
            .expect("preparation has no provider requirements")
            .expect("nonempty classification text");
        assert_eq!(prepared.schema_name(), "page_classification_single");
        assert_eq!(prepared.response_schema(), &single_schema);
        assert_eq!(
            prepared.prompt(),
            concat!(
                "You are a precise document classification system. Classify the page text below ",
                "using ONLY labels from this list: invoice, メモ.\n\n",
                "Return the single best label if one fits.\n\n",
                "Page text:\nInvoice {{ text }}.\n\n",
                "Respond as JSON that matches the provided schema. Do not invent labels not in ",
                "the list. If no label fits, return `{\"label\":null}` without a `confidence` field.",
            )
        );
    }

    #[test]
    fn multi_label_preparation_keeps_string_candidates_and_default_and_custom_prompts() {
        let mut config = PageClassificationConfig {
            labels: vec!["invoice".to_owned(), "メモ".to_owned()],
            multi_label: true,
            prompt_template: None,
            llm: crate::LlmConfig::default(),
        };
        let prepared = prepare_text_classification("text", &config).unwrap().unwrap();
        assert_eq!(prepared.schema_name(), "page_classification_multi");
        assert_eq!(
            prepared.response_schema(),
            &json!({
                "type": "object",
                "properties": { "labels": { "type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "label": { "type": "string", "enum": ["invoice", "メモ"] },
                        "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    },
                    "required": ["label"],
                    "additionalProperties": false,
                } } },
                "required": ["labels"],
                "additionalProperties": false,
            }),
        );
        assert_eq!(
            prepared.prompt(),
            concat!(
                "You are a precise document classification system. Classify the page text below ",
                "using ONLY labels from this list: invoice, メモ.\n\n",
                "Return every label that applies. Order is not significant.\n\n",
                "Page text:\ntext\n\n",
                "Respond as JSON that matches the provided schema. Do not invent labels not in ",
                "the list. If no label fits, return `{\"labels\":[]}`.",
            )
        );
        config.prompt_template = Some("{{ multi_label }}|{{ labels }}|{{ page_text }}".to_owned());
        let custom = prepare_text_classification("text", &config).unwrap().unwrap();
        assert_eq!(custom.prompt(), "True|invoice, メモ|text");
        assert_eq!(custom.response_schema(), prepared.response_schema());
    }

    #[test]
    fn preparing_text_classification_preserves_empty_input_and_template_errors() {
        let mut config = PageClassificationConfig {
            labels: Vec::new(),
            multi_label: false,
            prompt_template: Some("{{ broken".to_owned()),
            llm: crate::LlmConfig::default(),
        };
        assert!(prepare_text_classification("", &config).is_err());
        config.labels.push("invoice".to_owned());
        assert!(prepare_text_classification("", &config).unwrap().is_none());
        assert!(prepare_text_classification("document", &config).is_err());
    }

    #[tokio::test]
    async fn default_text_classifier_sends_the_prepared_prompt_and_schema() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-classification-fixture",
                "object": "chat.completion",
                "created": 0,
                "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": r#"{"label":"invoice","confidence":0.75}"# },
                    "finish_reason": "stop",
                }],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let config = PageClassificationConfig {
            labels: vec!["invoice".to_owned(), "memo".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm: crate::LlmConfig {
                model: "openai/gpt-4o-mini".to_owned(),
                api_key: Some("test-key".to_owned()),
                base_url: Some(server.uri()),
                timeout_secs: Some(5),
                max_retries: Some(0),
                ..Default::default()
            },
        };
        let text = "Invoice 42.";
        let prepared = prepare_text_classification(text, &config).unwrap().unwrap();
        assert!(server.received_requests().await.unwrap().is_empty());

        let labels = classify_text(text, &config).await.unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].label, "invoice");
        assert_eq!(labels[0].confidence, Some(0.75));

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let wire: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(wire["messages"][0]["content"].as_str(), Some(prepared.prompt()));
        let schema = &wire["response_format"]["json_schema"];
        assert_eq!(schema["name"].as_str(), Some(prepared.schema_name()));
        assert_eq!(&schema["schema"], prepared.response_schema());

        let raw = concat!("  \n```json\n", r#"{"label":"memo","label":"invoice",}"#, "\n```\n ");
        let calls = std::cell::Cell::new(0);
        let result = complete_text_classification_with(text, &config, |request| {
            calls.set(calls.get() + 1);
            assert_eq!(wire["messages"][0]["content"].as_str(), Some(request.prompt()));
            assert_eq!(schema["name"].as_str(), Some(request.schema_name()));
            assert_eq!(&schema["schema"], request.response_schema());
            std::future::ready(Ok::<_, crate::XbergError>((
                raw.to_owned(),
                Some(LlmUsage {
                    source: "caller_classification".to_owned(),
                    total_tokens: Some(19),
                    ..Default::default()
                }),
            )))
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(result.0, raw);
        let usage = result.1.unwrap();
        assert_eq!(usage.source, "caller_classification");
        assert_eq!(usage.total_tokens, Some(19));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn gemini_single_label_request_separates_taxonomy_and_abstention_on_the_wire() {
        let server = mount_gemini_abstention().await;
        let config = PageClassificationConfig {
            labels: vec!["invoice".to_owned(), "メモ".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm: crate::LlmConfig {
                model: "gemini/gemini-2.5-flash".to_owned(),
                api_key: Some("synthetic-local-key".to_owned()),
                base_url: Some(server.uri()),
                timeout_secs: Some(5),
                max_retries: Some(0),
                ..Default::default()
            },
        };
        let text = "No matching page.";
        let labels = classify_text(text, &config).await.expect("Gemini explicit abstention");
        assert!(labels.is_empty());
        let requests = server.received_requests().await.expect("Gemini requests");
        assert_eq!(requests.len(), 1);
        let wire: Value = serde_json::from_slice(&requests[0].body).expect("native request JSON");
        let prompt = wire["contents"][0]["parts"][0]["text"]
            .as_str()
            .expect("native Gemini prompt");
        assert!(prompt.contains(text));
        assert!(prompt.contains(r#"return `{"label":null}` without a `confidence` field."#));
        let generation = &wire["generationConfig"];
        assert_eq!(generation["responseMimeType"], "application/json");
        assert_eq!(
            generation["responseJsonSchema"],
            json!({
                "type": "object",
                "properties": {
                    "label": { "anyOf": [
                        { "type": "string", "enum": ["invoice", "メモ"] },
                        { "type": "null" },
                    ] },
                    "confidence": {
                        "type": "number", "minimum": 0.0, "maximum": 1.0, "description": "Omit when label is null.",
                    },
                },
                "required": ["label"],
            }),
        );
    }

    async fn mount_gemini_abstention() -> wiremock::MockServer {
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{header, method, path},
        };

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/models/gemini-2.5-flash:generateContent"))
            .and(header("x-goog-api-key", "synthetic-local-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "candidates": [{
                    "content": { "role": "model", "parts": [{ "text": r#"{"label":null}"# }] },
                    "finishReason": "STOP",
                }],
            })))
            .expect(1)
            .mount(&server)
            .await;

        server
    }

    #[tokio::test]
    async fn caller_owned_completion_retains_its_error_and_never_runs_for_unprepared_input() {
        #[derive(Debug)]
        enum CallerError {
            Preparation(crate::XbergError),
            Provider(u8),
        }

        impl From<crate::XbergError> for CallerError {
            fn from(error: crate::XbergError) -> Self {
                Self::Preparation(error)
            }
        }

        let mut config = PageClassificationConfig {
            labels: Vec::new(),
            prompt_template: None,
            multi_label: false,
            llm: crate::LlmConfig::default(),
        };
        let calls = std::cell::Cell::new(0);
        let complete = |_: PreparedTextClassification| {
            calls.set(calls.get() + 1);
            std::future::ready(Err::<(String, Option<LlmUsage>), _>(CallerError::Provider(42)))
        };
        let invalid = complete_text_classification_with("invoice", &config, complete).await;
        assert!(matches!(invalid, Err(CallerError::Preparation(error)) if error.to_string().contains("labels")));
        assert_eq!(calls.get(), 0);

        config.labels.push("invoice".to_owned());
        let empty = complete_text_classification_with("", &config, complete).await.unwrap();
        assert!(empty.is_none());
        assert_eq!(calls.get(), 0);

        let error = complete_text_classification_with("invoice", &config, complete)
            .await
            .unwrap_err();
        assert!(matches!(error, CallerError::Provider(42)));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn single_label_schema_accepts_candidates_and_explicit_abstention() {
        let labels = ["invoice".to_owned(), "memo".to_owned()];
        let schema = jsonschema::validator_for(&build_schema(&labels, false)).unwrap();
        for valid in [
            json!({"label": "invoice"}),
            json!({"label": "memo", "confidence": 0.75}),
            json!({"label": null}),
        ] {
            assert!(schema.is_valid(&valid), "must accept {valid}");
        }
        for invalid in [
            json!({}),
            json!([]),
            json!({"labels": []}),
            json!({"label": "unknown"}),
            json!({"label": 1}),
            json!({"label": "invoice", "confidence": null}),
            json!({"label": "invoice", "confidence": 1.01}),
            json!({"label": null, "extra": true}),
        ] {
            assert!(!schema.is_valid(&invalid), "must reject {invalid}");
        }
    }

    #[test]
    fn multi_label_schema_preserves_empty_arrays_and_string_candidates() {
        let labels = ["invoice".to_owned(), "memo".to_owned()];
        let schema = jsonschema::validator_for(&build_schema(&labels, true)).unwrap();
        assert!(schema.is_valid(&json!({"labels": []})));
        assert!(schema.is_valid(&json!({"labels": [{"label": "memo", "confidence": 1.0}]})));
        assert!(!schema.is_valid(&json!({"labels": [{"label": null}]})));
        assert!(!schema.is_valid(&json!({"label": null})));
        assert!(parse_response(2, &json!({"labels": []}), true).labels.is_empty());
    }

    #[test]
    fn parse_response_single_label_preserves_explicit_and_legacy_no_match() {
        for response in [
            json!({"label": null}),
            json!({"label": null, "confidence": 0.5}),
            json!({}),
            json!([]),
        ] {
            let parsed = parse_response(3, &response, false);
            assert_eq!(parsed.page_number, 3);
            assert!(parsed.labels.is_empty(), "must abstain for {response}");
        }
    }

    #[test]
    fn parse_response_single_label_extracts_label_and_confidence() {
        let payload = json!({ "label": "invoice", "confidence": 0.92 });
        let parsed = parse_response(3, &payload, false);
        assert_eq!(parsed.page_number, 3);
        assert_eq!(parsed.labels.len(), 1);
        assert_eq!(parsed.labels[0].label, "invoice");
        assert_eq!(parsed.labels[0].confidence, Some(0.92));
    }

    #[test]
    fn parse_response_multi_label_yields_every_entry() {
        let payload = json!({
            "labels": [
                {"label": "invoice", "confidence": 0.8},
                {"label": "memo"},
            ]
        });
        let parsed = parse_response(2, &payload, true);
        assert_eq!(parsed.page_number, 2);
        assert_eq!(parsed.labels.len(), 2);
        assert_eq!(parsed.labels[0].confidence, Some(0.8));
        assert_eq!(parsed.labels[1].confidence, None);
    }

    #[test]
    fn split_pages_respects_boundaries() {
        let content = "alpha\nbeta\ngamma";
        let boundaries = vec![
            crate::types::page::PageBoundary {
                byte_start: 0,
                byte_end: 6,
                page_number: 1,
            },
            crate::types::page::PageBoundary {
                byte_start: 6,
                byte_end: 11,
                page_number: 2,
            },
        ];
        let slices = split_pages(content, &boundaries);
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0].0, 1);
        assert_eq!(slices[0].1, "alpha\n");
        assert_eq!(slices[1].0, 2);
        assert_eq!(slices[1].1, "beta\n");
    }
}

//! Per-page LLM classification driver.
//!
//! Iterates the page boundaries attached to the extraction result, renders the
//! prompt for each page, and asks the configured LLM to return a
//! single-label or multi-label classification using
//! `llm::structured::complete_json`.

use serde_json::{Value, json};

use crate::core::config::PageClassificationConfig;
use crate::llm::structured::{JsonRequest, complete_json};
use crate::types::classification::{ClassificationLabel, PageClassification};
use crate::types::{ExtractedDocument, LlmUsage};
use crate::utils::fence;

macro_rules! classification_template {
    ($instruction:expr, $no_match:literal) => {
        concat!(
            "You are a precise document classification system. Classify the page text in the ",
            "user message using ONLY labels from this list: {{ labels }}.\n\n",
            $instruction,
            "\n\n",
            "Respond as JSON that matches the provided schema. Do not invent labels not in ",
            "the list. If no label fits, ",
            $no_match,
        )
    };
}

/// Default Jinja2 template used when `PageClassificationConfig::prompt_template`
/// is `None`. It renders to the system message and the delimited page text is the user message. A custom
/// template is sent as one user message; its variables are `labels` (joined comma-separated list),
/// `page_text` and `multi_label` (bool). A custom template has to use `page_text`.
pub const DEFAULT_CLASSIFICATION_TEMPLATE: &str = classification_template!(
    concat!(
        "{% if multi_label %}Return every label that applies. Order is not significant.",
        "{% else %}Return exactly one label — the single best fit.{% endif %}"
    ),
    "{% if multi_label %}return an empty array for `labels`{% else %}omit `label`{% endif %}."
);

const SINGLE_LABEL_ABSTENTION_TEMPLATE: &str = classification_template!(
    "Return the single best label if one fits.",
    "return `{\"label\":null}` without a `confidence` field."
);

/// Whether the template holds instructions only, so the page is sent as its own message.
fn is_builtin_template(template: &str) -> bool {
    template == DEFAULT_CLASSIFICATION_TEMPLATE || template == SINGLE_LABEL_ABSTENTION_TEMPLATE
}

pub(crate) fn require_page_text_placeholder(template: &str) -> crate::Result<()> {
    if is_builtin_template(template) {
        return Ok(());
    }
    crate::llm::prompts::require_document_variable(template, "page_classification.prompt_template", "page_text")
}

/// Build the JSON schema the LLM is constrained to obey.
///
/// Single-label schema: `{"label": str, "confidence": float?}`. Multi-label
/// schema: `{"labels": [{"label": str, "confidence": float?}]}`.
///
/// The single-label prompt lets the model omit `label` when nothing fits, so only a multi-label
/// entry requires it.
fn build_schema(labels: &[String], multi_label: bool) -> Value {
    let label_enum: Vec<Value> = labels.iter().map(|l| Value::String(l.clone())).collect();
    let mut label_object = json!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "enum": label_enum },
            "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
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
        label_object["required"] = json!([]);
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

    /// The system and user messages for one page. A default template holds the instructions only,
    /// and the page text is delimited;
    /// a custom template takes the page text itself and is the whole user message.
    fn render_prompt(&self, text: &str, multi_label: bool) -> crate::Result<(Option<String>, String)> {
        require_page_text_placeholder(self.template)?;
        let context = minijinja::context! {
            labels => &self.labels_joined,
            page_text => text,
            multi_label,
        };
        let rendered = crate::llm::prompts::render_template(self.template, &context)?;
        if is_builtin_template(self.template) {
            Ok((Some(fence::instructions(&rendered)), fence::fenced("PAGE", text)))
        } else {
            Ok((None, rendered))
        }
    }
}

/// Classify a single text snippet (one page or a standalone document body)
/// and return its labels plus the LLM call's usage record, if any.
///
/// # Errors
///
/// Returns an error when the prompt cannot be rendered or the LLM call fails. For a failed LLM
/// call, `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected` or `Timeout`, and
/// `Decode` for a reply that cannot be used.
#[cfg_attr(alef, alef(skip))]
pub async fn classify_one(
    text: &str,
    ctx: &ClassifyContext<'_>,
    config: &PageClassificationConfig,
) -> crate::Result<(Vec<ClassificationLabel>, Option<LlmUsage>)> {
    let (system, user) = ctx.render_prompt(text, config.multi_label)?;
    complete_classification(system.as_deref(), &user, ctx.schema_name, &ctx.schema, config).await
}

async fn complete_classification(
    system: Option<&str>,
    prompt: &str,
    schema_name: &str,
    schema: &Value,
    config: &PageClassificationConfig,
) -> crate::Result<(Vec<ClassificationLabel>, Option<LlmUsage>)> {
    let request = JsonRequest {
        system,
        prompt,
        schema_name,
        description: None,
        schema,
        reply_schema: None,
        strict: false,
        source: "page_classification",
    };
    let (value, usage) = complete_json(&config.llm, request).await?;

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
/// a half-populated vector; the usage of the calls already made stays in `result.llm_usage`.
///
/// For a failed LLM call, `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected`
/// or `Timeout`, and `Decode` for a reply that cannot be used.
pub async fn classify_pages(result: &mut ExtractedDocument, config: &PageClassificationConfig) -> crate::Result<()> {
    if config.labels.is_empty() {
        return Err(crate::XbergError::validation(
            "PageClassificationConfig.labels must contain at least one entry",
        ));
    }

    let mut pages: Vec<(u32, String)> = page_slices(result)
        .into_iter()
        .map(|(number, text)| (number, text.to_owned()))
        .collect();
    if pages.is_empty() {
        return Ok(());
    }

    let total_pages = pages.len();
    pages.truncate(config.max_pages.unwrap_or(total_pages));

    let ctx = ClassifyContext::new(config);
    let mut classifications: Vec<PageClassification> = Vec::with_capacity(pages.len());
    let mut usages: Vec<LlmUsage> = Vec::new();

    for (page_number, page_text) in pages {
        let (labels, usage) = match classify_one(&page_text, &ctx, config).await {
            Ok(reply) => reply,
            Err(error) => {
                crate::llm::usage::record_failed_stage(result, usages, &error);
                return Err(error);
            }
        };
        classifications.push(PageClassification { page_number, labels });
        if let Some(u) = usage {
            usages.push(u);
        }
    }

    warn_skipped_pages(result, classifications.len(), total_pages, config);
    if !classifications.is_empty() {
        result.page_classifications = Some(classifications);
    }
    if !usages.is_empty() {
        result.llm_usage.get_or_insert_with(Vec::new).extend(usages);
    }

    Ok(())
}

/// Record that `max_pages` left some pages unclassified.
pub(super) fn warn_skipped_pages(
    result: &mut ExtractedDocument,
    classified: usize,
    total: usize,
    config: &PageClassificationConfig,
) {
    if let Some(max_pages) = config.max_pages
        && total > max_pages
    {
        crate::core::diagnostics::push_warning(
            &mut result.processing_warnings,
            "page_classification",
            format!("classified {classified} of {total} pages (max_pages = {max_pages})"),
        );
    }
}

/// The rendered prompt and response schema for a single classification call.
#[cfg_attr(alef, alef(skip))]
pub struct PreparedTextClassification {
    prompt: String,
    system: Option<String>,
    user: String,
    schema_name: &'static str,
    response_schema: Value,
    multi_label: bool,
}

impl PreparedTextClassification {
    /// The whole prompt, for a provider call that takes one message: [`system`](Self::system), a
    /// blank line, then [`user`](Self::user).
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Instructions to send as the system message; `None` for a custom prompt template.
    #[cfg_attr(alef, alef(skip))]
    pub fn system(&self) -> Option<&str> {
        self.system.as_deref()
    }

    /// The user message.
    #[cfg_attr(alef, alef(skip))]
    pub fn user(&self) -> &str {
        &self.user
    }

    /// Stable identifier for the selected response schema.
    pub const fn schema_name(&self) -> &'static str {
        self.schema_name
    }

    /// JSON schema for validating the provider's structured reply.
    pub const fn response_schema(&self) -> &Value {
        &self.response_schema
    }

    /// Validate and parse the provider reply. An explicit abstention returns no labels.
    ///
    /// # Errors
    ///
    /// Returns an error if the reply violates the schema or supplies confidence for an abstention.
    #[cfg_attr(alef, alef(skip))]
    pub fn parse_response(&self, reply: &Value) -> crate::Result<Vec<ClassificationLabel>> {
        let validator = jsonschema::validator_for(&self.response_schema).map_err(|error| {
            crate::XbergError::validation(format!("Invalid prepared classification schema: {error}"))
        })?;
        if !validator.is_valid(reply)
            || (reply.get("label").is_some_and(Value::is_null) && reply.get("confidence").is_some())
        {
            return Err(crate::XbergError::validation("Invalid structured classification reply"));
        }
        Ok(parse_response(0, reply, self.multi_label).labels)
    }
}

/// Prepare a whole-document classification request without creating an LLM client.
///
/// The caller owns provider selection, the exchange, and validation of the reply.
/// Empty input with a valid label list produces no request.
///
/// # Errors
///
/// Returns an error when the label list is empty, a custom prompt template does not use
/// `page_text`, or the template cannot be rendered.
#[cfg_attr(alef, alef(skip))]
pub fn prepare_text_classification(
    text: &str,
    config: &PageClassificationConfig,
) -> crate::Result<Option<PreparedTextClassification>> {
    prepare_classification(text, config, false)
}

/// Prepare a single-label classification request with explicit abstention.
///
/// Uses the default classification prompt with instructions to return `{"label":null}`
/// when no label fits. Pass the reply to [`PreparedTextClassification::parse_response`].
///
/// # Errors
///
/// Returns an error for multi-label or custom-prompt settings, an empty taxonomy,
/// or a prompt rendering error.
#[cfg_attr(alef, alef(skip))]
pub fn prepare_text_classification_with_abstention(
    text: &str,
    config: &PageClassificationConfig,
) -> crate::Result<Option<PreparedTextClassification>> {
    if config.multi_label || config.prompt_template.is_some() {
        return Err(crate::XbergError::validation(
            "Single-label abstention requires single-label mode and the default prompt",
        ));
    }
    prepare_classification(text, config, true)
}

fn prepare_classification(
    text: &str,
    config: &PageClassificationConfig,
    allow_abstention: bool,
) -> crate::Result<Option<PreparedTextClassification>> {
    if config.labels.is_empty() {
        return Err(crate::XbergError::validation(
            "PageClassificationConfig.labels must contain at least one entry",
        ));
    }
    if text.is_empty() {
        return Ok(None);
    }

    let mut context = ClassifyContext::new(config);
    if allow_abstention {
        context.template = SINGLE_LABEL_ABSTENTION_TEMPLATE;
        let properties = &mut context.schema["properties"];
        let label = properties["label"].take();
        properties["label"] = json!({ "anyOf": [label, { "type": "null" }] });
        properties["confidence"]["description"] = json!("Omit when label is null.");
        context.schema["required"] = json!(["label"]);
        context.schema_name = "page_classification_single_abstention";
    }
    let (system, user) = context.render_prompt(text, config.multi_label)?;
    let prompt = match &system {
        Some(system) => format!("{system}\n\n{user}"),
        None => user.clone(),
    };
    Ok(Some(PreparedTextClassification {
        prompt,
        system,
        user,
        schema_name: context.schema_name,
        response_schema: context.schema,
        multi_label: config.multi_label,
    }))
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
/// For a failed LLM call, `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected`
/// or `Timeout`, and `Decode` for a reply that cannot be used.
pub async fn classify_text(text: &str, config: &PageClassificationConfig) -> crate::Result<Vec<ClassificationLabel>> {
    let Some(prepared) = prepare_text_classification(text, config)? else {
        return Ok(Vec::new());
    };
    let (labels, _usage) = complete_classification(
        prepared.system(),
        prepared.user(),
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
            max_pages: None,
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
                "label": { "type": "string", "enum": ["invoice", "メモ"] },
                "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
            },
            "required": [],
            "additionalProperties": false,
        });
        let prepared = prepare_text_classification("Invoice {{ text }}.", &single)
            .expect("preparation has no provider requirements")
            .expect("nonempty classification text");
        assert_eq!(prepared.schema_name(), "page_classification_single");
        assert_eq!(prepared.response_schema(), &single_schema);
        let system = fence::instructions(concat!(
            "You are a precise document classification system. Classify the page text in the ",
            "user message using ONLY labels from this list: invoice, メモ.\n\n",
            "Return exactly one label — the single best fit.\n\n",
            "Respond as JSON that matches the provided schema. Do not invent labels not in ",
            "the list. If no label fits, omit `label`.",
        ));
        assert_eq!(prepared.system(), Some(system.as_str()));
        assert_eq!(fence::delimited(prepared.user(), "PAGE").1, "Invoice {{ text }}.");
        assert_eq!(prepared.prompt(), format!("{system}\n\n{}", prepared.user()));

        let multi = PageClassificationConfig {
            multi_label: true,
            prompt_template: Some("{{ multi_label }}|{{ labels }}|{{ page_text }}".to_owned()),
            ..single
        };
        let prepared = prepare_text_classification("text", &multi).unwrap().unwrap();
        assert_eq!(prepared.prompt(), "True|invoice, メモ|text");
        assert_eq!(prepared.schema_name(), "page_classification_multi");
        let mut label_entry = single_schema.clone();
        label_entry["required"] = json!(["label"]);
        assert_eq!(
            prepared.response_schema(),
            &json!({
                "type": "object",
                "properties": { "labels": { "type": "array", "items": label_entry } },
                "required": ["labels"],
                "additionalProperties": false,
            }),
        );
    }

    #[test]
    fn the_multi_label_default_prompt_asks_for_an_empty_labels_array() {
        let config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned()],
            multi_label: true,
            prompt_template: None,
            llm: crate::LlmConfig::default(),
        };

        let prepared = prepare_text_classification("text", &config).unwrap().unwrap();

        let system = fence::instructions(concat!(
            "You are a precise document classification system. Classify the page text in the ",
            "user message using ONLY labels from this list: invoice.\n\n",
            "Return every label that applies. Order is not significant.\n\n",
            "Respond as JSON that matches the provided schema. Do not invent labels not in ",
            "the list. If no label fits, return an empty array for `labels`.",
        ));
        assert_eq!(prepared.system(), Some(system.as_str()));
    }

    #[test]
    fn abstention_profile_aligns_prompt_schema_and_parsing() {
        let config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned(), "メモ".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm: crate::LlmConfig::default(),
        };
        let forced = prepare_text_classification("text", &config).unwrap().unwrap();
        let abstention = prepare_text_classification_with_abstention("text", &config)
            .unwrap()
            .unwrap();
        assert_eq!(abstention.schema_name(), "page_classification_single_abstention");
        assert_eq!(
            abstention.response_schema(),
            &json!({
                "type": "object",
                "properties": {
                    "label": {
                        "anyOf": [{"type": "string", "enum": ["invoice", "メモ"]}, {"type": "null"}]
                    },
                    "confidence": {
                        "type": "number", "minimum": 0.0, "maximum": 1.0,
                        "description": "Omit when label is null."
                    }
                },
                "required": ["label"],
                "additionalProperties": false
            })
        );
        let system = fence::instructions(concat!(
            "You are a precise document classification system. Classify the page text in the ",
            "user message using ONLY labels from this list: invoice, メモ.\n\n",
            "Return the single best label if one fits.\n\n",
            "Respond as JSON that matches the provided schema. Do not invent labels not in ",
            "the list. If no label fits, return `{\"label\":null}` without a `confidence` field.",
        ));
        assert_eq!(abstention.system(), Some(system.as_str()));
        assert_eq!(fence::delimited(abstention.user(), "PAGE").1, "text");
        assert_eq!(abstention.prompt(), format!("{system}\n\n{}", abstention.user()));
        assert!(abstention.parse_response(&json!({"label": null})).unwrap().is_empty());
        assert!(forced.parse_response(&json!({"label": null})).is_err());
        assert!(forced.parse_response(&json!({})).unwrap().is_empty());

        let labels = abstention
            .parse_response(&json!({"label": "メモ", "confidence": 0.75}))
            .unwrap();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].label, "メモ");
        assert_eq!(labels[0].confidence, Some(0.75));

        for invalid in [
            json!({}),
            json!({"label": "unknown"}),
            json!({"label": null, "confidence": 0.0}),
            json!({"label": "invoice", "confidence": 1.1}),
            json!({"label": "invoice", "confidence": -0.1}),
            json!({"label": "invoice", "extra": true}),
            json!({"label": ["invoice"]}),
        ] {
            assert!(
                matches!(
                    abstention.parse_response(&invalid),
                    Err(crate::XbergError::Validation { message, .. })
                        if message == "Invalid structured classification reply"
                ),
                "{invalid}"
            );
        }
    }

    #[test]
    fn abstention_profile_rejects_other_modes_and_custom_prompts() {
        let mut config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned()],
            multi_label: true,
            prompt_template: None,
            llm: crate::LlmConfig::default(),
        };
        assert!(prepare_text_classification_with_abstention("text", &config).is_err());
        config.multi_label = false;
        assert!(
            prepare_text_classification_with_abstention("", &config)
                .unwrap()
                .is_none()
        );
        config.prompt_template = Some("Return exactly one label".to_owned());
        assert!(prepare_text_classification_with_abstention("text", &config).is_err());
    }

    #[test]
    fn preparing_text_classification_preserves_empty_input_and_template_errors() {
        let mut config = PageClassificationConfig {
            max_pages: None,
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
            max_pages: None,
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
        assert_eq!(wire["messages"][0]["role"], "system");
        assert_eq!(wire["messages"][0]["content"].as_str(), prepared.system());
        assert_eq!(wire["messages"][1]["role"], "user");
        // Each preparation delimits the page with its own nonce.
        let sent = wire["messages"][1]["content"].as_str().expect("user message");
        assert_eq!(fence::delimited(sent, "PAGE").1, text);
        assert_eq!(fence::delimited(prepared.user(), "PAGE").1, text);
        let schema = &wire["response_format"]["json_schema"];
        assert_eq!(schema["name"].as_str(), Some(prepared.schema_name()));
        assert_eq!(&schema["schema"], prepared.response_schema());
    }

    #[tokio::test]
    async fn a_single_label_reply_that_omits_the_label_yields_no_labels() {
        let (_server, llm) = crate::llm::transport::test_client::provider("{}", 1).await;
        let config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm,
        };

        let labels = classify_text("A shopping list.", &config).await.expect("no label fits");

        assert!(labels.is_empty());
    }

    #[tokio::test]
    async fn a_failed_page_keeps_the_usage_of_the_pages_before_it() {
        let (_server, llm) = crate::llm::transport::test_client::failing_after("{\"label\":\"invoice\"}", 2).await;
        let config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm,
        };
        let mut result = three_page_document();

        classify_pages(&mut result, &config)
            .await
            .expect_err("the third request fails");

        let usage = result.llm_usage.expect("the two answered pages were billed");
        assert_eq!(usage.len(), 2);
        assert!(usage.iter().all(|entry| entry.source == "page_classification"));
        assert!(result.page_classifications.is_none());
    }

    fn three_page_document() -> ExtractedDocument {
        let boundaries = (0..3)
            .map(|page| crate::types::page::PageBoundary {
                byte_start: page * 4,
                byte_end: page * 4 + 4,
                page_number: page as u32 + 1,
            })
            .collect();
        ExtractedDocument {
            content: "one\ntwo\nsix\n".to_owned(),
            metadata: crate::types::Metadata {
                pages: Some(crate::types::page::PageStructure {
                    total_count: 3,
                    unit_type: crate::types::page::PageUnitType::Page,
                    boundaries: Some(boundaries),
                    pages: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn max_pages_limits_the_calls_and_says_what_was_skipped() {
        use crate::llm::transport::scoped;
        use crate::llm::transport::test_client::RecordingClient;

        let client = RecordingClient::new("{\"label\":\"invoice\"}");
        let config = PageClassificationConfig {
            labels: vec!["invoice".to_owned()],
            multi_label: false,
            prompt_template: None,
            max_pages: Some(2),
            llm: crate::LlmConfig {
                model: "openai/gpt-4o-mini".to_owned(),
                ..Default::default()
            },
        };
        let mut result = three_page_document();

        scoped(client.slot(), classify_pages(&mut result, &config))
            .await
            .expect("classification succeeds");

        assert_eq!(client.sources().len(), 2);
        let pages: Vec<u32> = result
            .page_classifications
            .expect("classifications")
            .iter()
            .map(|page| page.page_number)
            .collect();
        assert_eq!(pages, [1, 2]);
        assert_eq!(result.processing_warnings.len(), 1);
        assert_eq!(result.processing_warnings[0].source, "page_classification");
        assert_eq!(
            result.processing_warnings[0].message,
            "classified 2 of 3 pages (max_pages = 2)"
        );
    }

    #[test]
    fn build_schema_single_label_uses_label_field() {
        let labels = vec!["invoice".to_string(), "memo".to_string()];
        let schema = build_schema(&labels, false);
        assert_eq!(schema["properties"]["label"]["type"], "string");
        assert!(schema["properties"]["labels"].is_null());
    }

    #[test]
    fn build_schema_multi_label_uses_labels_array() {
        let labels = vec!["invoice".to_string(), "memo".to_string()];
        let schema = build_schema(&labels, true);
        assert_eq!(schema["properties"]["labels"]["type"], "array");
        assert_eq!(
            schema["properties"]["labels"]["items"]["properties"]["label"]["type"],
            "string"
        );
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

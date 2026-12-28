//! liter-llm zero-shot NER backend.
//!
//! Uses a fixed JSON-schema prompt to coax any chat model into producing
//! `[{text, category, start, end}]` arrays. The output is reconciled with the
//! source text — entities whose `text` field is not actually a substring of
//! the input are dropped so the caller never gets phantom offsets, and every
//! occurrence of a mention is reported, not just the first.

use std::collections::HashSet;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Result;
use crate::core::config::llm::LlmConfig;
use crate::llm::structured::{JsonRequest, complete_json};
use crate::llm::usage::usage_from_error;
use crate::types::LlmUsage;
use crate::types::entity::{Entity, EntityCategory};
use crate::utils::fence;

use super::backend::NerBackend;
use super::offsets;

/// Word-token budget for one NER request.
///
/// A whole document in a single prompt either overruns the model's context
/// window or gets its tail quietly ignored; either way the entities in the tail
/// are never detected and the PII they cover is never redacted
/// (xberg-io/xberg#262). Long input is windowed instead.
const LLM_WINDOW_TOKENS: usize = 2_000;

/// Token overlap between adjacent request windows, so a mention sitting on a
/// window boundary is still seen whole by one of them.
const LLM_WINDOW_OVERLAP_TOKENS: usize = 128;

/// liter-llm-backed NER backend.
#[derive(Debug, Clone)]
#[cfg_attr(alef, alef(skip))]
pub struct LlmBackend {
    config: LlmConfig,
}

impl LlmBackend {
    /// Create a new LLM-backed NER backend with the given LLM configuration.
    pub fn new(config: LlmConfig) -> Self {
        Self { config }
    }
}

#[derive(Debug, Deserialize)]
struct EntityWire {
    text: String,
    category: String,
    #[serde(default)]
    confidence: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct EntityListWire {
    entities: Vec<EntityWire>,
}

#[async_trait]
impl NerBackend for LlmBackend {
    async fn detect(&self, text: &str, categories: &[EntityCategory]) -> Result<Vec<Entity>> {
        self.detect_with_custom(text, categories, &[]).await
    }

    async fn detect_with_custom(
        &self,
        text: &str,
        categories: &[EntityCategory],
        custom_labels: &[String],
    ) -> Result<Vec<Entity>> {
        self.detect_with_usage(text, categories, custom_labels, &mut Vec::new())
            .await
    }

    /// Detect entities, windowing long input and reporting every occurrence.
    ///
    /// Two fixes live in this loop:
    ///
    /// - Each mention the model reports is resolved against the **whole**
    ///   source, not just its window, and every occurrence becomes an entity.
    ///   Resolving only the first hit meant the second and third copy of the
    ///   same name stayed in the redacted output (xberg-io/xberg#200).
    /// - The source is windowed so a long document does not lose its tail
    ///   (xberg-io/xberg#262).
    ///
    /// A failed window aborts the whole call: a partial entity stream would
    /// under-redact silently, which is worse than a surfaced error.
    async fn detect_with_usage(
        &self,
        text: &str,
        categories: &[EntityCategory],
        custom_labels: &[String],
        usages: &mut Vec<LlmUsage>,
    ) -> Result<Vec<Entity>> {
        let windows = offsets::split_into_windows(text, LLM_WINDOW_TOKENS, LLM_WINDOW_OVERLAP_TOKENS);
        if windows.is_empty() {
            return Ok(Vec::new());
        }

        let label_lookup: std::collections::HashMap<String, String> = custom_labels
            .iter()
            .map(|l| (l.to_ascii_lowercase(), l.clone()))
            .collect();

        let mut resolved: HashSet<(EntityCategory, String)> = HashSet::new();
        let mut out: Vec<Entity> = Vec::new();

        for window in &windows {
            let (system, user) = build_ner_prompt(&window.text, categories, custom_labels);
            let schema = ner_response_schema();
            let reply_schema = ner_reply_schema();
            let request = JsonRequest {
                system: Some(&system),
                prompt: &user,
                schema_name: "entity_list",
                description: Some("Named entity recognition output."),
                schema: &schema,
                reply_schema: Some(&reply_schema),
                strict: true,
                source: "ner",
            };
            let (value, usage) = complete_json(&self.config, request)
                .await
                .inspect_err(|error| usages.extend(usage_from_error(error)))?;
            usages.extend(usage);

            let wire: EntityListWire = serde_json::from_value(value)
                .map_err(|e| crate::XbergError::parsing(format!("LLM NER backend returned malformed JSON: {e}")))?;

            for ent in wire.entities {
                let category = parse_category(&ent.category, &label_lookup);
                if !resolved.insert((category.clone(), ent.text.clone())) {
                    continue;
                }
                out.extend(offsets::entities_for_every_occurrence(
                    text,
                    &ent.text,
                    category,
                    ent.confidence,
                ));
            }
        }

        out.sort_by_key(|e| (e.start, e.end));
        out.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.category == b.category);
        Ok(out)
    }
}

fn parse_category(raw: &str, custom_lookup: &std::collections::HashMap<String, String>) -> EntityCategory {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "person" => EntityCategory::Person,
        "organization" | "org" => EntityCategory::Organization,
        "location" | "place" => EntityCategory::Location,
        "date" => EntityCategory::Date,
        "time" => EntityCategory::Time,
        "money" => EntityCategory::Money,
        "percent" => EntityCategory::Percent,
        "email" => EntityCategory::Email,
        "phone" => EntityCategory::Phone,
        "url" => EntityCategory::Url,
        _ => {
            if let Some(label) = custom_lookup.get(&lower) {
                EntityCategory::Custom(label.clone())
            } else {
                EntityCategory::Custom(raw.to_string())
            }
        }
    }
}

/// The system and user messages of one NER request; the system message lists the requested
/// categories.
///
/// With neither configured categories nor custom labels the model is given a
/// default category set rather than an empty list. ~keep
fn build_ner_prompt(text: &str, categories: &[EntityCategory], custom_labels: &[String]) -> (String, String) {
    let mut category_strings: Vec<String> = if categories.is_empty() && custom_labels.is_empty() {
        ["person", "organization", "location", "date", "email", "phone", "url"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    } else {
        categories.iter().map(category_label).collect()
    };
    for label in custom_labels {
        if !category_strings.iter().any(|c| c.eq_ignore_ascii_case(label)) {
            category_strings.push(label.clone());
        }
    }

    let category_list = category_strings.join(", ");
    let system = format!(
        "Identify named entities in the text of the user message. For each entity, return:\n\
         - text: the exact mention as it appears in the input\n\
         - category: one of {category_list}\n\
         - confidence: a number between 0 and 1\n\n\
         Return JSON only, conforming to the supplied schema."
    );
    (fence::instructions(&system), fence::fenced("TEXT", text))
}

/// JSON schema for the NER structured-output response.
///
/// Strict structured output requires every object to be closed and every property to be required,
/// so an optional value is a nullable one.
fn ner_response_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "entities": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string" },
                        "category": { "type": "string" },
                        "confidence": { "type": ["number", "null"] }
                    },
                    "required": ["text", "category", "confidence"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["entities"],
        "additionalProperties": false
    })
}

/// The schema a reply is checked against.
///
/// A provider that does not enforce strict output may leave `confidence` out, which the reply
/// parser accepts.
fn ner_reply_schema() -> Value {
    let mut schema = ner_response_schema();
    schema["properties"]["entities"]["items"]["required"] = json!(["text", "category"]);
    schema
}

fn category_label(category: &EntityCategory) -> String {
    match category {
        EntityCategory::Person => "person".into(),
        EntityCategory::Organization => "organization".into(),
        EntityCategory::Location => "location".into(),
        EntityCategory::Date => "date".into(),
        EntityCategory::Time => "time".into(),
        EntityCategory::Money => "money".into(),
        EntityCategory::Percent => "percent".into(),
        EntityCategory::Email => "email".into(),
        EntityCategory::Phone => "phone".into(),
        EntityCategory::Url => "url".into(),
        EntityCategory::Custom(label) => label.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn backend(server: &MockServer) -> LlmBackend {
        LlmBackend::new(LlmConfig {
            model: "openai/gpt-4o-mini".to_owned(),
            api_key: Some("test-key".to_owned()),
            base_url: Some(server.uri()),
            load_env: Some(false),
            max_retries: Some(0),
            ..Default::default()
        })
    }

    async fn reply_with(server: &MockServer, response: ResponseTemplate) {
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(response)
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn requests_the_strict_entity_list_schema() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-ner", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "{\"entities\":[]}"},
                    "finish_reason": "stop"
                }]
            })),
        )
        .await;

        let entities = backend(&server).detect("Ada", &[]).await.expect("detection succeeds");
        assert!(entities.is_empty());

        let requests = server.received_requests().await.expect("wire requests available");
        let body: Value = requests[0].body_json().expect("JSON request");
        let schema = &body["response_format"]["json_schema"];
        assert_eq!(schema["name"], "entity_list");
        assert_eq!(schema["description"], "Named entity recognition output.");
        assert_eq!(schema["strict"], true);
        assert_eq!(schema["schema"], ner_response_schema());

        let root = &schema["schema"];
        assert_eq!(root["additionalProperties"], false);
        assert_eq!(root["required"], json!(["entities"]));
        let item = &root["properties"]["entities"]["items"];
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(item["required"], json!(["text", "category", "confidence"]));
        assert_eq!(item["properties"]["confidence"]["type"], json!(["number", "null"]));
    }

    #[tokio::test]
    async fn a_null_confidence_keeps_the_entity() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-ner", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "{\"entities\":[{\"text\":\"Ada\",\"category\":\"person\",\"confidence\":null}]}"
                    },
                    "finish_reason": "stop"
                }]
            })),
        )
        .await;

        let entities = backend(&server).detect("Ada", &[]).await.expect("detection succeeds");

        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].text, "Ada");
        assert_eq!(entities[0].category, EntityCategory::Person);
        assert_eq!(entities[0].confidence, None);
    }

    #[tokio::test]
    async fn a_reply_without_confidence_keeps_the_entity() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "chatcmpl-ner", "object": "chat.completion", "created": 0, "model": "gpt-4o-mini",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": "{\"entities\":[{\"text\":\"Ada\",\"category\":\"person\"}]}"
                    },
                    "finish_reason": "stop"
                }]
            })),
        )
        .await;

        let entities = backend(&server).detect("Ada", &[]).await.expect("detection succeeds");

        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].text, "Ada");
        assert_eq!(entities[0].confidence, None);
    }

    #[tokio::test]
    async fn a_rejected_request_is_a_permanent_provider_failure() {
        let server = MockServer::start().await;
        reply_with(
            &server,
            ResponseTemplate::new(400).set_body_json(json!({
                "error": {"message": "bad schema", "type": "invalid_request_error"}
            })),
        )
        .await;

        let error = backend(&server)
            .detect("Ada", &[])
            .await
            .expect_err("the provider rejects");
        assert!(crate::llm::provider_failure::is_permanent_provider_failure(&error));
        assert!(
            error.to_string().contains("LLM JSON-schema request failed (ner):"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn llm_usage_has_one_entry_per_window_and_keeps_a_rejected_reply() {
        use crate::llm::usage::test_support::{billed_reply, config_for};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(billed_reply(Some("{\"entities\":[]}"), "stop"))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(billed_reply(Some("not json"), "stop"))
            .expect(1)
            .mount(&server)
            .await;
        let text = "word ".repeat(LLM_WINDOW_TOKENS + 500);
        let mut usages = Vec::new();

        LlmBackend::new(config_for(&server))
            .detect_with_usage(&text, &[], &[], &mut usages)
            .await
            .expect_err("the second window's reply is not JSON");

        let billed: Vec<(&str, Option<u64>)> = usages
            .iter()
            .map(|usage| (usage.source.as_str(), usage.total_tokens))
            .collect();
        assert_eq!(billed, [("ner", Some(14)), ("ner", Some(14))]);
    }
}

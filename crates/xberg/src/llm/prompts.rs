//! Default Jinja2 prompt templates for LLM-based operations.
//!
//! Templates use [minijinja](https://docs.rs/minijinja) syntax. Users can
//! supply custom templates via the `prompt` configuration field using the
//! same variable names.
//!
//! A custom extraction or classification template is the whole user message, so it has to use the
//! variable that holds the document (`content`, `page_text` or `chunks`). One that does not is
//! rejected before any request.
//!
//! # Available variables
//!
//! ## Structured extraction (`structured_extraction.prompt`)
//! - `{{ content }}` — The extracted document text. The default template does not use it: it is
//!   the system message, and the document is sent as the user message.
//! - `{{ schema }}` — The JSON schema as a formatted string.
//! - `{{ schema_name }}` — The schema name.
//! - `{{ schema_description }}` — The schema description (may be empty).
//!
//! ## VLM OCR (`ocr.vlm_prompt`)
//! - `{{ language }}` — The document language code (e.g., "eng", "deu").

/// Default Jinja2 template for structured data extraction.
pub const STRUCTURED_EXTRACTION_TEMPLATE: &str = "\
You are a document data extraction system. Extract structured data from the \
document in the user message according to the provided JSON schema.

{% if schema_description %}Schema description: {{ schema_description }}

{% endif %}\
Extract the requested data and return valid JSON that conforms to the schema. \
Return ONLY the JSON object, with no additional text, explanation, or markdown formatting.";

/// Default Jinja2 template for VLM OCR.
pub const VLM_OCR_TEMPLATE: &str = "\
Extract all visible text from this image. \
Reproduce the text exactly as it appears, preserving the original structure, \
paragraph breaks, and reading order. \
Transcribe every occurrence of repeated text in order: never merge, skip or \
summarize a paragraph, sentence or line because it repeats earlier text. \
Render mathematical formulas as LaTeX, wrapped in $$ for display equations \
and $ for inline ones. \
Do not add any commentary, explanation, or formatting beyond what is present \
in the image. \
If the image contains no text, respond with an empty string.\
{% if language and language != 'eng' and language != 'en' %}

The document is in language: {{ language }}\
{% endif %}";

/// Render a Jinja2 template with the given context variables.
pub(crate) fn render_template(template: &str, context: &minijinja::value::Value) -> crate::Result<String> {
    let env = minijinja::Environment::new();
    let tmpl = env
        .template_from_str(template)
        .map_err(|e| crate::XbergError::validation(format!("Invalid prompt template: {e}")))?;
    tmpl.render(context)
        .map_err(|e| crate::XbergError::validation(format!("Failed to render prompt template: {e}")))
}

/// Reject a custom template that never reads `variable`, the one that holds the document.
pub(crate) fn require_document_variable(template: &str, setting: &str, variable: &str) -> crate::Result<()> {
    let env = minijinja::Environment::new();
    let parsed = env
        .template_from_str(template)
        .map_err(|e| crate::XbergError::validation(format!("Invalid prompt template: {e}")))?;
    // `undeclared_variables` misses a template that reassigns the variable from itself, such as
    // `{% set content = content[:4000] %}`, so the rendered text decides then. ~keep
    let output_for = |document: &str| {
        let context = std::collections::BTreeMap::from([(variable.to_owned(), document.to_owned())]);
        parsed.render(context).ok()
    };
    if parsed.undeclared_variables(false).contains(variable)
        || output_for("first document") != output_for("another document")
    {
        Ok(())
    } else {
        Err(crate::XbergError::validation(format!(
            "`{setting}` has no `{{{{ {variable} }}}}` placeholder, so the document would not be sent to the model"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test: VLM_OCR_TEMPLATE must instruct the model to render math as
    /// LaTeX, and the pre-existing `{% if language %}` block must still render
    /// correctly for both a non-English language and the English no-op case.
    #[test]
    fn test_vlm_ocr_template_includes_math_instruction_and_language_block() {
        let ctx_non_english = minijinja::context! { language => "deu" };
        let prompt = render_template(VLM_OCR_TEMPLATE, &ctx_non_english).unwrap();
        assert!(prompt.contains("LaTeX"), "must instruct math as LaTeX; got: {prompt}");
        assert!(
            prompt.contains("$$"),
            "must mention the display-math delimiter; got: {prompt}"
        );
        assert!(
            prompt.contains("language: deu"),
            "language block must still render; got: {prompt}"
        );

        let ctx_english = minijinja::context! { language => "eng" };
        let prompt_en = render_template(VLM_OCR_TEMPLATE, &ctx_english).unwrap();
        assert!(
            prompt_en.contains("LaTeX"),
            "math instruction must be unconditional; got: {prompt_en}"
        );
        assert!(
            !prompt_en.contains("language:"),
            "English must skip the language hint; got: {prompt_en}"
        );
    }

    #[test]
    fn a_template_must_read_the_document_variable() {
        for template in [
            "Text: {{ content }}",
            "{% if content %}{{ content | upper }}{% endif %}",
            "{% set content = content[:5] %}{{ content }}",
        ] {
            assert!(
                require_document_variable(template, "setting", "content").is_ok(),
                "{template}"
            );
        }
        for template in [
            "No placeholder",
            "{{ schema }}",
            "{% set content = 'fixed' %}{{ content }}",
        ] {
            let error = require_document_variable(template, "setting", "content").expect_err(template);
            assert!(
                error.to_string().contains("`setting` has no `{{ content }}`"),
                "{error}"
            );
        }
    }

    #[test]
    fn test_vlm_ocr_template_requires_repeated_text_preserved_issue_2132() {
        let prompt = render_template(VLM_OCR_TEMPLATE, &minijinja::context! { language => "eng" }).unwrap();
        assert!(
            prompt.contains("Transcribe every occurrence of repeated text in order"),
            "must instruct preserving repeats; got: {prompt}"
        );
        assert!(
            prompt.contains("never merge, skip or summarize"),
            "must forbid collapsing repeats; got: {prompt}"
        );
    }
}

/// What each stage that sends document text puts on the wire.
#[cfg(test)]
mod stage_tests {
    use crate::llm::transport::test_client::provider;
    use crate::utils::fence;

    const DOCUMENT: &str = "Zanzibar ledger 4711";

    /// The system and user messages of each request, which must be exactly those two.
    #[cfg(any(feature = "translation", feature = "summarization-llm", feature = "ner-llm"))]
    async fn default_messages(server: &wiremock::MockServer) -> Vec<(String, String)> {
        messages(server)
            .await
            .into_iter()
            .map(|request| {
                let roles: Vec<&str> = request.iter().map(|(role, _)| role.as_str()).collect();
                assert_eq!(roles, ["system", "user"]);
                (request[0].1.clone(), request[1].1.clone())
            })
            .collect()
    }

    /// Two renders of one default stage: each `label` delimiter holds exactly the text the stage
    /// was given, the two nonces differ, and the instructions hold no document text.
    fn assert_delimited(renders: [(&str, &str); 2], label: &str, expected: &str) {
        for (system, user) in renders {
            assert!(system.ends_with(fence::DATA_NOTICE), "{system}");
            assert!(!system.contains(DOCUMENT), "{system}");
            assert_eq!(fence::delimited(user, label).1, expected);
        }
        assert_ne!(
            fence::delimited(renders[0].1, label).0,
            fence::delimited(renders[1].1, label).0
        );
    }

    #[cfg(any(feature = "translation", feature = "summarization-llm", feature = "ner-llm"))]
    fn pair((system, user): &(String, String)) -> (&str, &str) {
        (system, user)
    }

    /// `(role, content)` for every message of every request.
    async fn messages(server: &wiremock::MockServer) -> Vec<Vec<(String, String)>> {
        let requests = server.received_requests().await.expect("wire requests available");
        requests
            .iter()
            .map(|request| {
                let body: serde_json::Value = request.body_json().expect("JSON request");
                body["messages"]
                    .as_array()
                    .expect("messages")
                    .iter()
                    .map(|message| {
                        let text = |value: &serde_json::Value| value.as_str().expect("text").to_owned();
                        (text(&message["role"]), text(&message["content"]))
                    })
                    .collect()
            })
            .collect()
    }

    #[tokio::test]
    async fn structured_extraction_separates_instructions_from_the_document() {
        use crate::core::config::llm::StructuredExtractionConfig;

        let (server, llm) = provider("{}", 3).await;
        let mut config = StructuredExtractionConfig {
            schema: serde_json::json!({"type": "object"}),
            llm,
            ..Default::default()
        };

        for _ in 0..2 {
            crate::llm::structured::extract_structured(DOCUMENT, &config)
                .await
                .expect("default prompt");
        }
        config.prompt = Some("Read: {{ content }}".to_owned());
        crate::llm::structured::extract_structured(DOCUMENT, &config)
            .await
            .expect("custom prompt");

        let requests = messages(&server).await;
        assert_default_pair(&requests, "DOCUMENT");
        assert_eq!(requests[2], [("user".to_owned(), format!("Read: {DOCUMENT}"))]);
    }

    fn refusal<T: std::fmt::Debug>(result: crate::Result<T>) -> String {
        match result {
            Err(crate::XbergError::Validation { message, .. }) => message,
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn structured_extraction_refuses_a_prompt_without_the_document() {
        use crate::core::config::ExtractionConfig;
        use crate::core::config::llm::StructuredExtractionConfig;

        let (server, llm) = provider("{}", 0).await;
        let config = StructuredExtractionConfig {
            schema: serde_json::json!({"type": "object"}),
            prompt: Some("Fill {{ schema }}".to_owned()),
            llm,
            ..Default::default()
        };
        let expected = "`structured_extraction.prompt` has no `{{ content }}` placeholder, \
                        so the document would not be sent to the model";

        let sent = crate::llm::structured::extract_structured(DOCUMENT, &config).await;
        assert_eq!(refusal(sent), expected);
        let extraction = ExtractionConfig {
            structured_extraction: Some(config),
            ..Default::default()
        };
        assert_eq!(refusal(extraction.validate()), expected);
        assert!(messages(&server).await.is_empty());
    }

    #[cfg(feature = "classification")]
    #[tokio::test]
    async fn page_classification_refuses_a_template_without_the_page() {
        use crate::classification::llm::classify_text;
        use crate::core::config::{ExtractionConfig, PageClassificationConfig};

        let (server, llm) = provider("{}", 0).await;
        let mut config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned()],
            multi_label: false,
            prompt_template: Some("Label with {{ labels }}".to_owned()),
            llm,
        };
        let expected = "`page_classification.prompt_template` has no `{{ page_text }}` placeholder, \
                        so the document would not be sent to the model";

        assert_eq!(refusal(classify_text(DOCUMENT, &config).await), expected);
        let mut extraction = ExtractionConfig {
            page_classification: Some(config.clone()),
            ..Default::default()
        };
        assert_eq!(refusal(extraction.validate()), expected);
        assert!(messages(&server).await.is_empty());

        // The built-in text as a custom template still sends the page on its own.
        config.prompt_template =
            Some(crate::classification::llm::page_classifier::DEFAULT_CLASSIFICATION_TEMPLATE.into());
        extraction.page_classification = Some(config);
        extraction.validate().expect("built-in template");
    }

    #[cfg(feature = "classification")]
    #[tokio::test]
    async fn chunk_classification_refuses_a_template_without_the_chunks() {
        use crate::classification::llm::classify_chunk_texts;
        use crate::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition, ExtractionConfig};

        let (server, llm) = provider("{}", 0).await;
        let config = ChunkClassificationConfig {
            prompt_template: Some("Label with {{ definitions }}".to_owned()),
            definitions: vec![ChunkClassificationDefinition {
                label: "invoice".to_owned(),
                description: "Billing text".to_owned(),
            }],
            llm,
            batch_size: 10,
            max_concurrency: 1,
        };
        let expected = "`chunk_classification.prompt_template` has no `{{ chunks }}` placeholder, \
                        so the document would not be sent to the model";

        assert_eq!(refusal(classify_chunk_texts(&[DOCUMENT], &config).await), expected);
        let extraction = ExtractionConfig {
            chunk_classification: Some(config),
            ..Default::default()
        };
        assert_eq!(refusal(extraction.validate()), expected);
        assert!(messages(&server).await.is_empty());
    }

    /// The first two requests are renders of a default prompt over [`DOCUMENT`].
    fn assert_default_pair(requests: &[Vec<(String, String)>], label: &str) {
        let renders = [&requests[0], &requests[1]].map(|request| {
            let roles: Vec<&str> = request.iter().map(|(role, _)| role.as_str()).collect();
            assert_eq!(roles, ["system", "user"]);
            (request[0].1.as_str(), request[1].1.as_str())
        });
        assert_delimited(renders, label, DOCUMENT);
    }

    #[cfg(feature = "translation")]
    #[tokio::test]
    async fn translation_separates_instructions_from_segments_and_batches() {
        use crate::core::config::TranslationConfig;

        let (server, llm) = provider(r#"["Zelle"]"#, 4).await;
        let config = TranslationConfig {
            max_segment_chars: 16_000,
            target_lang: "de".to_owned(),
            source_lang: None,
            preserve_markup: false,
            llm,
        };
        for _ in 0..2 {
            let mut result = crate::types::ExtractedDocument {
                content: DOCUMENT.to_owned(),
                tables: vec![std::sync::Arc::new(crate::types::Table {
                    cells: vec![vec![DOCUMENT.to_owned()]],
                    ..Default::default()
                })],
                ..Default::default()
            };
            crate::text::translation::llm::translate_result(&mut result, &config)
                .await
                .expect("translation succeeds");
        }

        let requests = default_messages(&server).await;
        assert_eq!(requests.len(), 4);
        assert_delimited([pair(&requests[0]), pair(&requests[2])], "TEXT", DOCUMENT);
        let batch = format!("[\"{DOCUMENT}\"]");
        assert_delimited([pair(&requests[1]), pair(&requests[3])], "SEGMENTS", &batch);
    }

    #[cfg(feature = "summarization-llm")]
    #[tokio::test]
    async fn summarisation_separates_instructions_from_the_document() {
        let (server, llm) = provider("A ledger.", 2).await;

        for _ in 0..2 {
            crate::text::summarization::llm::summarize_with_llm(DOCUMENT, &llm, None)
                .await
                .expect("summary");
        }

        let requests = default_messages(&server).await;
        assert_delimited([pair(&requests[0]), pair(&requests[1])], "DOCUMENT", DOCUMENT);
    }

    #[cfg(all(feature = "ner-llm", not(all(target_os = "android", target_arch = "x86_64"))))]
    #[tokio::test]
    async fn entity_recognition_separates_instructions_from_the_text() {
        use crate::text::ner::backend::NerBackend;

        let (server, llm) = provider(r#"{"entities":[]}"#, 2).await;
        let backend = crate::text::ner::llm::LlmBackend::new(llm);

        for _ in 0..2 {
            backend.detect(DOCUMENT, &[]).await.expect("detection");
        }

        let requests = default_messages(&server).await;
        assert_delimited([pair(&requests[0]), pair(&requests[1])], "TEXT", DOCUMENT);
    }

    #[cfg(feature = "classification")]
    #[tokio::test]
    async fn page_classification_separates_instructions_from_the_page() {
        use crate::classification::llm::classify_text;
        use crate::core::config::PageClassificationConfig;

        let (server, llm) = provider("{}", 3).await;
        let mut config = PageClassificationConfig {
            max_pages: None,
            labels: vec!["invoice".to_owned()],
            multi_label: false,
            prompt_template: None,
            llm,
        };

        for _ in 0..2 {
            classify_text(DOCUMENT, &config).await.expect("default prompt");
        }
        config.prompt_template = Some("Label: {{ page_text }}".to_owned());
        classify_text(DOCUMENT, &config).await.expect("custom prompt");

        let requests = messages(&server).await;
        assert_default_pair(&requests, "PAGE");
        assert_eq!(requests[2], [("user".to_owned(), format!("Label: {DOCUMENT}"))]);
    }

    #[cfg(feature = "classification")]
    #[tokio::test]
    async fn chunk_classification_separates_instructions_from_the_chunks() {
        use crate::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition};

        let (server, llm) = provider(r#"{"results":[]}"#, 3).await;
        let mut config = ChunkClassificationConfig {
            prompt_template: None,
            definitions: vec![ChunkClassificationDefinition {
                label: "invoice".to_owned(),
                description: "Billing text".to_owned(),
            }],
            llm,
            batch_size: 10,
            max_concurrency: 1,
        };
        let chunk = crate::types::Chunk {
            content: DOCUMENT.to_owned(),
            chunk_type: Default::default(),
            embedding: None,
            sparse_embedding: None,
            late_interaction: None,
            metadata: crate::types::ChunkMetadata {
                byte_start: 0,
                byte_end: DOCUMENT.len(),
                token_count: None,
                chunk_index: 0,
                total_chunks: 1,
                first_page: None,
                last_page: None,
                heading_context: None,
                heading_path: Vec::new(),
                image_indices: Vec::new(),
                node_ids: Vec::new(),
                page_spans: Vec::new(),
                classifications: Vec::new(),
            },
        };
        let mut result = crate::types::ExtractedDocument {
            chunks: Some(vec![chunk]),
            ..Default::default()
        };

        for _ in 0..2 {
            crate::classification::llm::classify_chunks(&mut result, &config)
                .await
                .expect("default prompt");
        }
        config.prompt_template = Some("Label: {{ chunks }}".to_owned());
        crate::classification::llm::classify_chunks(&mut result, &config)
            .await
            .expect("custom prompt");

        let requests = messages(&server).await;
        assert_default_pair(&requests, "CHUNK");
        assert!(requests[0][1].1.starts_with("[0]\n--- BEGIN CHUNK_"));
        assert_eq!(requests[2], [("user".to_owned(), format!("Label: [0]\n{DOCUMENT}"))]);
    }
}

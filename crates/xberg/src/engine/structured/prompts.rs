//! Build system + user prompts for the vision-LLM call.
//!
//! This is the generic prompt-assembly mechanism: it substitutes `{{var}}`
//! placeholders, fences untrusted content with a per-call nonce, truncates the
//! extracted-text excerpt at a caller-supplied limit, and optionally appends a
//! caller-supplied citation instruction. All policy text (system prompt, context
//! template, citation instruction) and all limits are **parameters** — no preset
//! type, no embedded instruction template, and no environment read live here.

use crate::heuristics::StructuredCallMode;
use crate::utils::fence;

/// Truncate `text` to at most `max_bytes` bytes, backing off to the nearest
/// UTF-8 char boundary so the slice never panics on multi-byte input.
///
/// `max_bytes` is a byte budget (it bounds the excerpt's serialized size); when
/// the cut point lands inside a multi-byte character the excerpt is shortened to
/// the preceding boundary rather than panicking.
fn truncate_to_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Built prompt components ready to send to the vision model.
#[derive(Debug, Clone)]
pub struct BuiltPrompt {
    /// System instruction primer.
    pub system: String,
    /// User content (text + images context). None for VisionOnly / Skip modes.
    pub user_text: Option<String>,
}

/// Build system + user prompts from caller-supplied text and context.
///
/// - System prompt is `system_prompt` with `{{var}}` substitution from `user_context`.
/// - `citation_instruction` is appended to the system prompt when `Some`.
/// - User text includes `context_template` (if present) + the extracted excerpt,
///   truncated at `max_excerpt_bytes` and placed between `BEGIN EXTRACTED_TEXT_<nonce>` and
///   `END EXTRACTED_TEXT_<nonce>` marker lines. An empty excerpt gets no markers.
/// - VisionOnly / Skip modes set `user_text` to None.
pub fn build_prompt(
    system_prompt: &str,
    context_template: Option<&str>,
    extracted_text_excerpt: &str,
    user_context: Option<&serde_json::Map<String, serde_json::Value>>,
    call_mode: StructuredCallMode,
    citation_instruction: Option<&str>,
    max_excerpt_bytes: usize,
) -> BuiltPrompt {
    let mut system = substitute_vars(system_prompt, user_context);

    if let Some(instruction) = citation_instruction {
        system.push_str(instruction);
    }

    let user_text = match call_mode {
        StructuredCallMode::VisionOnly => None,
        StructuredCallMode::Skip => {
            tracing::warn!("build_prompt called with Skip mode; treating as no content");
            None
        }
        StructuredCallMode::TextOnly
        | StructuredCallMode::TextPlusVision
        | StructuredCallMode::TextOnlyWithVisionFallback => {
            let mut content = String::new();

            if let Some(template) = context_template {
                let rendered = substitute_vars(template, user_context);
                content.push_str(&rendered);
            }

            let excerpt = truncate_to_char_boundary(extracted_text_excerpt, max_excerpt_bytes);

            if !excerpt.is_empty() {
                if !content.is_empty() {
                    content.push_str("\n\n---\n\n");
                }
                content.push_str(&fence::fenced("EXTRACTED_TEXT", excerpt));
            }

            Some(content)
        }
    };

    BuiltPrompt { system, user_text }
}

/// Build a vision-fallback prompt when text-only extraction was low confidence.
///
/// Composes the system prompt (with optional citation instruction), the context
/// template, the original text excerpt (fenced, truncated at `max_excerpt_bytes`),
/// the prior text-only JSON output, a confidence breakdown, and a fallback
/// instruction.
///
/// Returns the composed `user_text` (text only — images come separately in the request).
#[allow(clippy::too_many_arguments)]
pub fn build_vision_fallback_prompt(
    system_prompt: &str,
    context_template: Option<&str>,
    extracted_text_excerpt: &str,
    user_context: Option<&serde_json::Map<String, serde_json::Value>>,
    prior_json: &serde_json::Value,
    confidence: &crate::heuristics::confidence::ExtractionConfidence,
    citation_instruction: Option<&str>,
    max_excerpt_bytes: usize,
) -> BuiltPrompt {
    let mut system = substitute_vars(system_prompt, user_context);

    if let Some(instruction) = citation_instruction {
        system.push_str(instruction);
    }

    let mut content = String::new();

    if let Some(template) = context_template {
        let rendered = substitute_vars(template, user_context);
        content.push_str(&rendered);
    }

    let excerpt = truncate_to_char_boundary(extracted_text_excerpt, max_excerpt_bytes);

    let nonce = fence::nonce();

    if !excerpt.is_empty() {
        if !content.is_empty() {
            content.push_str("\n\n");
        }
        content.push_str(&fence::fenced_with(&nonce, "EXTRACTED_TEXT", excerpt));
        content.push('\n');
    }

    content.push_str("\nPrior text-only extraction (low confidence):\n");
    let prior = serde_json::to_string_pretty(prior_json).unwrap_or_else(|_| {
        let fallback = serde_json::json!({"error": "prior extraction unavailable"});
        serde_json::to_string_pretty(&fallback).unwrap_or_default()
    });
    content.push_str(&fence::fenced_with(&nonce, "PRIOR_JSON", &prior));
    content.push_str("\n\n");

    content.push_str("Confidence breakdown of prior extraction:\n");
    content.push_str(&format!(
        "  - Text coverage: {:.2}%\n",
        confidence.text_coverage * 100.0
    ));
    if let Some(ocr) = confidence.ocr_aggregate {
        content.push_str(&format!("  - OCR confidence: {:.2}%\n", ocr * 100.0));
    }
    content.push_str(&format!("  - Schema compliance: {:?}\n", confidence.schema_compliance));
    content.push_str(&format!("  - Combined score: {:.2}%\n", confidence.combined * 100.0));

    content.push_str(
        "\nPlease review the source pages directly and produce a corrected/completed JSON output matching the schema. Focus on details the text extraction may have missed.",
    );

    BuiltPrompt {
        system,
        user_text: Some(content),
    }
}

/// Decide whether a text-only pass's confidence warrants escalating to a
/// vision-fallback call, building the fallback prompt via
/// [`build_vision_fallback_prompt`] when it does.
///
/// Returns `Some` when `confidence.combined` falls strictly below
/// `fallback_threshold`; `None` when the text-only result is confident enough
/// and no escalation is needed. Mirrors the fallback decision made by
/// structured-extraction orchestrators built on this mechanism, but
/// `fallback_threshold` is a caller-supplied parameter — this mechanism bakes
/// in no default threshold.
#[allow(clippy::too_many_arguments)]
pub fn escalate_if_below_threshold(
    system_prompt: &str,
    context_template: Option<&str>,
    extracted_text_excerpt: &str,
    user_context: Option<&serde_json::Map<String, serde_json::Value>>,
    prior_json: &serde_json::Value,
    confidence: &crate::heuristics::confidence::ExtractionConfidence,
    fallback_threshold: f32,
    citation_instruction: Option<&str>,
    max_excerpt_bytes: usize,
) -> Option<BuiltPrompt> {
    if confidence.combined >= fallback_threshold {
        return None;
    }

    Some(build_vision_fallback_prompt(
        system_prompt,
        context_template,
        extracted_text_excerpt,
        user_context,
        prior_json,
        confidence,
        citation_instruction,
        max_excerpt_bytes,
    ))
}

/// Substitute {{var}} placeholders from the provided context map.
/// Missing vars leave the placeholder intact (do not error).
fn substitute_vars(template: &str, context: Option<&serde_json::Map<String, serde_json::Value>>) -> String {
    let Some(context) = context else {
        return template.to_string();
    };
    let mut result = String::new();
    let mut chars = template.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '{' && chars.peek() == Some(&'{') {
            chars.next();
            let (name, closed) = read_variable_name(&mut chars);
            if closed {
                append_variable_value(&name, context, &mut result);
            } else {
                result.push_str("{{");
                result.push_str(&name);
            }
        } else {
            result.push(character);
        }
    }
    result
}

fn read_variable_name(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> (String, bool) {
    let mut name = String::new();
    while let Some(character) = chars.next() {
        if character == '}' && chars.peek() == Some(&'}') {
            chars.next();
            return (name, true);
        }
        name.push(character);
    }
    (name, false)
}

fn append_variable_value(name: &str, context: &serde_json::Map<String, serde_json::Value>, result: &mut String) {
    match context.get(name) {
        None | Some(serde_json::Value::Null) => append_placeholder(name, result),
        Some(serde_json::Value::Bool(value)) => result.push_str(&value.to_string()),
        Some(serde_json::Value::Number(value)) => result.push_str(&value.to_string()),
        Some(serde_json::Value::String(value)) => result.push_str(value),
        Some(value) => {
            if let Ok(value) = serde_json::to_string(value) {
                result.push_str(&value);
            } else {
                append_placeholder(name, result);
            }
        }
    }
}

fn append_placeholder(name: &str, result: &mut String) {
    result.push_str("{{");
    result.push_str(name);
    result.push_str("}}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heuristics::confidence::{ExtractionConfidence, SchemaCompliance};

    /// Caller-supplied excerpt cap used across the assembly tests (a
    /// conventional 200k limit, supplied as a plain parameter).
    const TEST_MAX_EXCERPT: usize = 200_000;

    /// A literal citation instruction, supplied as a parameter — no preset, and
    /// not the worker's embedded `CITATION_INSTRUCTION` text.
    const TEST_CITATION_INSTRUCTION: &str = "\n\n---\n\nFORMAT EACH FIELD WITH value/page/bbox/confidence.\n";

    #[test]
    fn context_substitution_all_vars_present() {
        let mut context = serde_json::Map::new();
        context.insert("entity_type".to_string(), serde_json::json!("invoice"));
        context.insert("document_kind".to_string(), serde_json::json!("receipt"));

        let prompt = build_prompt(
            "Extract {{entity_type}} from the {{document_kind}}.",
            Some("Context: {{entity_type}}"),
            "text",
            Some(&context),
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains("Extract invoice from the receipt."));
        assert!(prompt.user_text.unwrap().contains("Context: invoice"));
    }

    #[test]
    fn context_substitution_missing_var_leaves_placeholder() {
        let mut context = serde_json::Map::new();
        context.insert("entity_type".to_string(), serde_json::json!("invoice"));

        let prompt = build_prompt(
            "Extract {{entity_type}} from {{missing_var}}.",
            None,
            "text",
            Some(&context),
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains("Extract invoice from {{missing_var}}."));
    }

    #[test]
    fn context_substitution_with_nested_json() {
        let mut context = serde_json::Map::new();
        context.insert("config".to_string(), serde_json::json!({"nested": "value"}));

        let prompt = build_prompt(
            "Use {{config}}",
            None,
            "text",
            Some(&context),
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains(r#"{"nested":"value"}"#));
    }

    #[test]
    fn context_substitution_with_number() {
        let mut context = serde_json::Map::new();
        context.insert("threshold".to_string(), serde_json::json!(0.95));

        let prompt = build_prompt(
            "Precision: {{threshold}}",
            None,
            "text",
            Some(&context),
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains("Precision: 0.95"));
    }

    #[test]
    fn context_substitution_with_bool() {
        let mut context = serde_json::Map::new();
        context.insert("strict".to_string(), serde_json::json!(true));

        let prompt = build_prompt(
            "Strict mode: {{strict}}",
            None,
            "text",
            Some(&context),
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains("Strict mode: true"));
    }

    #[test]
    fn text_only_includes_excerpt() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            "Sample extracted text",
            None,
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert_eq!(prompt.system, "You are a helpful extractor.");
        assert!(prompt.user_text.is_some());
        assert!(prompt.user_text.unwrap().contains("Sample extracted text"));
    }

    #[test]
    fn vision_only_has_no_user_text() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            "Sample extracted text",
            None,
            StructuredCallMode::VisionOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert_eq!(prompt.system, "You are a helpful extractor.");
        assert!(prompt.user_text.is_none());
    }

    #[test]
    fn skip_mode_returns_none_with_warning() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            "text",
            None,
            StructuredCallMode::Skip,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.user_text.is_none());
        assert_eq!(prompt.system, "You are a helpful extractor.");
    }

    #[test]
    fn text_plus_vision_includes_excerpt() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            "Sample text with images",
            None,
            StructuredCallMode::TextPlusVision,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.user_text.is_some());
        assert!(prompt.user_text.unwrap().contains("Sample text with images"));
    }

    #[test]
    fn citation_instruction_appended_when_passed() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            "text",
            None,
            StructuredCallMode::TextOnly,
            Some(TEST_CITATION_INSTRUCTION),
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains(TEST_CITATION_INSTRUCTION));
    }

    #[test]
    fn citation_instruction_not_appended_when_none() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            "text",
            None,
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        assert_eq!(prompt.system, "You are a helpful extractor.");
    }

    #[test]
    fn excerpt_truncated_at_max_excerpt_bytes() {
        let long_excerpt = "a".repeat(300_000);

        let prompt = build_prompt(
            "You are a helpful extractor.",
            None,
            &long_excerpt,
            None,
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        let user_text = prompt.user_text.unwrap();
        assert!(user_text.len() < 300_000);
        assert!(user_text.contains(&"a".repeat(1000)));
    }

    #[test]
    fn context_template_merged_with_excerpt() {
        let prompt = build_prompt(
            "You are a helpful extractor.",
            Some("Document type: invoice"),
            "Invoice number: 12345",
            None,
            StructuredCallMode::TextOnly,
            None,
            TEST_MAX_EXCERPT,
        );

        let user_text = prompt.user_text.unwrap();
        assert!(user_text.contains("Document type: invoice"));
        assert!(user_text.contains("Invoice number: 12345"));
        assert!(user_text.contains("---"));
    }

    #[test]
    fn vision_fallback_includes_excerpt_prior_and_confidence() {
        let confidence = ExtractionConfidence {
            text_coverage: 0.5,
            ocr_aggregate: Some(0.8),
            schema_compliance: SchemaCompliance::PartialValid,
            combined: 0.6,
        };
        let prior = serde_json::json!({"name": "Alice"});

        let prompt = build_vision_fallback_prompt(
            "You are a helpful extractor.",
            None,
            "Sample extracted text",
            None,
            &prior,
            &confidence,
            Some(TEST_CITATION_INSTRUCTION),
            TEST_MAX_EXCERPT,
        );

        assert!(prompt.system.contains(TEST_CITATION_INSTRUCTION));
        let user_text = prompt.user_text.unwrap();
        assert!(user_text.contains("Sample extracted text"));
        assert!(user_text.contains("Prior text-only extraction"));
        assert!(user_text.contains("\"name\": \"Alice\""));
        assert!(user_text.contains("Text coverage: 50.00%"));
        assert!(user_text.contains("OCR confidence: 80.00%"));
        assert!(user_text.contains("Combined score: 60.00%"));
    }

    #[test]
    fn vision_fallback_truncates_excerpt() {
        let confidence = ExtractionConfidence {
            text_coverage: 1.0,
            ocr_aggregate: None,
            schema_compliance: SchemaCompliance::AllValid,
            combined: 1.0,
        };
        let prior = serde_json::json!({});
        let long_excerpt = "b".repeat(300_000);

        let prompt = build_vision_fallback_prompt(
            "system",
            None,
            &long_excerpt,
            None,
            &prior,
            &confidence,
            None,
            TEST_MAX_EXCERPT,
        );

        let user_text = prompt.user_text.unwrap();
        assert!(!user_text.contains(&"b".repeat(300_000)));
        assert!(user_text.contains(&"b".repeat(1000)));
    }

    #[test]
    fn should_escalate_when_confidence_is_below_threshold() {
        let confidence = ExtractionConfidence {
            text_coverage: 0.5,
            ocr_aggregate: Some(0.4),
            schema_compliance: SchemaCompliance::PartialValid,
            combined: 0.4,
        };
        let prior = serde_json::json!({"name": "Alice"});

        let decision = escalate_if_below_threshold(
            "You are a helpful extractor.",
            None,
            "Sample extracted text",
            None,
            &prior,
            &confidence,
            0.6,
            None,
            TEST_MAX_EXCERPT,
        );

        let prompt = decision.expect("confidence 0.4 < threshold 0.6 must escalate");
        let user_text = prompt.user_text.expect("fallback prompt carries user text");
        assert!(user_text.contains("Prior text-only extraction"));
        assert!(user_text.contains("\"name\": \"Alice\""));
    }

    #[test]
    fn should_not_escalate_when_confidence_meets_threshold() {
        let confidence = ExtractionConfidence {
            text_coverage: 0.9,
            ocr_aggregate: None,
            schema_compliance: SchemaCompliance::AllValid,
            combined: 0.6,
        };
        let prior = serde_json::json!({"name": "Alice"});

        let decision = escalate_if_below_threshold(
            "You are a helpful extractor.",
            None,
            "Sample extracted text",
            None,
            &prior,
            &confidence,
            0.6,
            None,
            TEST_MAX_EXCERPT,
        );

        assert!(
            decision.is_none(),
            "confidence 0.6 meeting threshold 0.6 must not escalate"
        );
    }

    #[test]
    fn the_excerpt_is_delimited_with_a_nonce_that_changes_per_prompt() {
        let build = |excerpt: &str| {
            build_prompt(
                "system",
                Some("Context"),
                excerpt,
                None,
                StructuredCallMode::TextOnly,
                None,
                TEST_MAX_EXCERPT,
            )
            .user_text
            .expect("text-only mode yields user text")
        };
        let first = build("Total: 12 EUR");
        let second = build("Total: 12 EUR");

        let (first_nonce, excerpt) = fence::delimited(&first, "EXTRACTED_TEXT");
        assert_eq!(excerpt, "Total: 12 EUR");
        assert_ne!(first_nonce, fence::delimited(&second, "EXTRACTED_TEXT").0);
        assert!(
            first.starts_with("Context\n\n---\n\n--- BEGIN EXTRACTED_TEXT_"),
            "{first}"
        );
        assert_eq!(build(""), "Context");
    }

    #[test]
    fn multibyte_excerpt_truncation_does_not_panic() {
        let multibyte = "世".repeat(200);
        let max_bytes = 100usize;

        let prompt = build_prompt(
            "system",
            None,
            &multibyte,
            None,
            StructuredCallMode::TextOnly,
            None,
            max_bytes,
        );
        let user_text = prompt.user_text.expect("text-only mode yields user text");
        let (_, excerpt) = fence::delimited(&user_text, "EXTRACTED_TEXT");
        assert!(excerpt.len() <= max_bytes);
        assert!(excerpt.chars().all(|c| c == '世'));

        let confidence = ExtractionConfidence {
            text_coverage: 1.0,
            ocr_aggregate: None,
            schema_compliance: SchemaCompliance::AllValid,
            combined: 1.0,
        };
        let fallback = build_vision_fallback_prompt(
            "system",
            None,
            &multibyte,
            None,
            &serde_json::json!({}),
            &confidence,
            None,
            max_bytes,
        );
        assert!(fallback.user_text.expect("fallback user text").contains('世'));
    }
}

#[cfg(test)]
#[path = "prompts_lint_tests.rs"]
mod lint_tests;

//! LLM-driven abstractive summarisation.
//!
//! Wraps `llm::text_completion::complete_text_with` with instructions
//! tuned for summary generation. Returns the prose summary plus the captured
//! LLM usage entry so the caller can append it to
//! [`crate::types::ExtractedDocument::llm_usage`].

use crate::core::config::LlmConfig;
use crate::types::LlmUsage;
use crate::utils::fence;

/// Source label embedded in the [`LlmUsage`] entry produced by this backend.
pub const USAGE_SOURCE: &str = "summarisation_abstractive";

const DEFAULT_MAX_TOKENS: u32 = 256;

/// Upper bound on input characters sent to the LLM. Roughly 32k tokens at the
/// common ~4 chars/token rule of thumb — comfortably below the context window
/// of every supported model and prevents pathological token-budget blowups for
/// large documents.
const MAX_PROMPT_INPUT_CHARS: usize = 128 * 1024;

/// Run abstractive summarisation against the configured LLM.
///
/// `text` is the document content to summarise (already extracted by the
/// pipeline). `max_tokens` softly bounds the requested summary length in
/// natural-language tokens; `None` uses `DEFAULT_MAX_TOKENS`.
///
/// Returns the summary string, the (optional) usage record and whether the provider cut the
/// summary off at the token limit.
///
/// # Errors
///
/// Propagates any LLM client / request error returned by
/// `llm::text_completion::complete_text_with`.
#[cfg_attr(alef, alef(skip))]
pub async fn summarize_with_llm(
    text: &str,
    llm_config: &LlmConfig,
    max_tokens: Option<u32>,
) -> crate::Result<(String, Option<LlmUsage>, bool)> {
    let target = max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
    let trimmed = truncate_input(text, MAX_PROMPT_INPUT_CHARS);
    let (system, user) = build_prompt(trimmed, target);
    let completion =
        crate::llm::text_completion::complete_text_with(llm_config, Some(&system), &user, USAGE_SOURCE).await?;
    Ok((completion.text, completion.usage, completion.truncated))
}

/// Slice `text` to at most `limit` characters on a UTF-8 boundary.
fn truncate_input(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The system and user messages of one summary request.
fn build_prompt(text: &str, target_tokens: u32) -> (String, String) {
    let system = format!(
        "Summarise the document in the user message in approximately {target_tokens} tokens. \
         Produce a single concise prose paragraph. Do not include bullet lists, \
         markdown formatting, headings, or commentary about the summary itself. \
         Preserve named entities, numbers, and the document's original tone."
    );
    (fence::instructions(&system), fence::fenced("DOCUMENT", text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_prompt_embeds_text_and_budget() {
        let (system, user) = build_prompt("hello world", 32);
        assert!(system.contains("32 tokens"));
        assert!(!system.contains("hello world"));
        assert_eq!(fence::delimited(&user, "DOCUMENT").1, "hello world");
    }

    #[test]
    fn truncate_input_passes_short_strings_through() {
        assert_eq!(truncate_input("hello", 100), "hello");
    }

    #[test]
    fn truncate_input_clips_long_strings_on_char_boundary() {
        let long = "a".repeat(MAX_PROMPT_INPUT_CHARS + 16);
        let truncated = truncate_input(&long, MAX_PROMPT_INPUT_CHARS);
        assert_eq!(truncated.len(), MAX_PROMPT_INPUT_CHARS);
    }

    #[test]
    fn truncate_input_respects_utf8_boundaries() {
        let s = "äöü".repeat(100);
        let truncated = truncate_input(&s, 5);
        assert!(truncated.len() <= 5);
        assert!(s.starts_with(truncated));
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }
}

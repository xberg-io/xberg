mod cjk_utils;
mod config;
mod core;
mod filters;
mod semantic;
// The `summarization` feature may be off, so the splitter it shares is compiled from its file.
#[cfg(not(feature = "summarization"))]
#[path = "../summarization/sentences.rs"]
mod sentences;
mod simd_text;

#[cfg(feature = "summarization")]
use crate::text::summarization::sentences;

pub use config::ReductionLevel;
pub(crate) use config::TokenReductionConfig;
pub(crate) use core::TokenReducer;

/// Reduces token count in text while preserving meaning and structure.
///
/// This function removes stopwords, redundancy, and applies compression techniques
/// based on the specified reduction level. Supports 64 languages with automatic
/// stopword removal and optional semantic clustering.
///
/// # Arguments
///
/// * `text` - The input text to reduce
/// * `config` - Configuration specifying reduction level and options
/// * `language_hint` - Optional ISO 639-3 language code (e.g., "eng", "spa")
///
/// # Returns
///
/// Returns the reduced text with preserved structure (markdown, code blocks).
///
/// # Errors
///
/// Returns an error if the language hint is invalid or stopwords cannot be loaded.
///
/// # Examples
///
/// Callers outside the crate set [`crate::core::config::TokenReductionOptions`] on the extraction
/// config.
pub(crate) fn reduce_tokens(
    text: &str,
    config: &TokenReductionConfig,
    language_hint: Option<&str>,
) -> crate::error::Result<String> {
    let reducer = TokenReducer::new(config, language_hint)?;
    Ok(reducer.reduce(text))
}

//! Output format configuration and validation.
//!
//! This module defines the `OutputFormat` enum for controlling how extraction
//! results are formatted (plain text, markdown, HTML, etc.) and provides
//! serialization/deserialization support.

use serde::de::value::{Error as ValueError, StrDeserializer};
use serde::de::{DeserializeOwned, IntoDeserializer};
use serde::{Deserialize, Serialize};
use std::str::FromStr;

/// Parse a config enum by its serde names, so `str::parse` accepts exactly the strings
/// deserialization accepts. `message` describes a rejected value.
pub(crate) fn parse_serde_name<T: DeserializeOwned>(name: &str, message: impl FnOnce() -> String) -> crate::Result<T> {
    let deserializer: StrDeserializer<'_, ValueError> = name.into_deserializer();
    T::deserialize(deserializer).map_err(|_| crate::XbergError::validation(message()))
}

/// Assert that `str::parse` and deserialization agree: both accept every `accepted` name with the
/// same value, and both reject every `rejected` one.
#[cfg(test)]
pub(crate) fn assert_parse_matches_serde<T>(accepted: &[&str], rejected: &[&str])
where
    T: FromStr + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let both = |name: &str| {
        (
            name.parse::<T>().ok(),
            serde_json::from_value::<T>(serde_json::Value::from(name)).ok(),
        )
    };
    for name in accepted {
        let (parsed, deserialized) = both(name);
        assert!(parsed.is_some(), "{name} must parse");
        assert_eq!(parsed, deserialized, "{name}");
    }
    for name in rejected {
        assert_eq!(both(name), (None, None), "{name} must be rejected");
    }
}

/// Output format for extraction results.
///
/// Controls the format of the `content` field in `ExtractedDocument`.
/// When set to `Markdown`, `Djot`, or `Html`, the output uses that format.
/// `Plain` returns the raw extracted text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum OutputFormat {
    /// Plain text content only
    #[serde(alias = "text")]
    Plain,
    /// Markdown format (default)
    #[default]
    #[serde(alias = "md")]
    Markdown,
    /// Djot markup format
    Djot,
    /// HTML format
    Html,
    /// JSON tree format with heading-driven sections.
    Json,
    /// Docling DocTags format (tables rendered as OTSL).
    DocTags,
    /// Custom renderer registered via the RendererRegistry.
    /// The string is the renderer name (e.g., "docx", "latex").
    #[serde(untagged)]
    Custom(String),
}

impl OutputFormat {
    /// The name of this format's renderer in the registry, or `None` for `Plain`, whose output is
    /// the plain `content` itself.
    pub(crate) fn renderer_name(&self) -> Option<&str> {
        match self {
            OutputFormat::Plain => None,
            OutputFormat::Markdown => Some("markdown"),
            OutputFormat::Djot => Some("djot"),
            OutputFormat::Html => Some("html"),
            OutputFormat::Json => Some("json"),
            OutputFormat::DocTags => Some("doctags"),
            OutputFormat::Custom(name) => Some(name.as_str()),
        }
    }

    /// Whether a renderer registered in `plugins` has taken this format's name from the built-in
    /// one.
    pub(crate) fn uses_replaced_renderer(&self, plugins: &crate::plugins::set::PluginSet) -> bool {
        self.renderer_name()
            .is_some_and(|name| plugins.renderers().read().is_replaced(name))
    }

    /// Reject a [`OutputFormat::Custom`] name that no renderer of `plugins` is registered under.
    pub(crate) fn require_renderer(&self, plugins: &crate::plugins::set::PluginSet) -> crate::Result<()> {
        let OutputFormat::Custom(name) = self else {
            return Ok(());
        };
        crate::plugins::ensure_renderers_initialized(plugins);
        let mut registered = plugins.renderers().read().list();
        if registered.contains(name) {
            return Ok(());
        }
        registered.sort_unstable();
        Err(crate::XbergError::validation(format!(
            "unknown output format `{name}`; register a renderer under that name before extracting. \
             Registered renderers: {}",
            registered.join(", ")
        )))
    }
}

impl std::fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OutputFormat::Plain => write!(f, "plain"),
            OutputFormat::Markdown => write!(f, "markdown"),
            OutputFormat::Djot => write!(f, "djot"),
            OutputFormat::Html => write!(f, "html"),
            OutputFormat::Json => write!(f, "json"),
            OutputFormat::DocTags => write!(f, "doctags"),
            OutputFormat::Custom(name) => write!(f, "{}", name),
        }
    }
}

/// Names are matched exactly, as in a config file. Any other string is a [`OutputFormat::Custom`]
/// renderer name, which extraction rejects unless a renderer is registered under it.
impl FromStr for OutputFormat {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        parse_serde_name(s, || format!("invalid output format `{s}`"))
    }
}

/// Controls how Jupyter notebook code cells are rendered during extraction.
///
/// A code cell carries both its **source** and any **outputs** that were saved in
/// the notebook. Callers ingesting notebooks for AI agents want different slices of
/// this depending on the task. Xberg never executes cells — `Outputs` and `Both`
/// only surface outputs already stored in the `.ipynb`.
///
/// This toggle governs a code cell's **source body** and its **saved outputs**.
/// Markdown (prose) cells and structural markers (kernel language, cell id, tags,
/// execution count) are unaffected — prose always renders and markers orient the
/// reader regardless of mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JupyterCellRendering {
    /// Render the code source as a fenced code block; omit saved outputs.
    Source,
    /// Omit the code source; render only the saved cell outputs.
    Outputs,
    /// Render both the code source and the saved outputs (default; preserves the
    /// historical behavior).
    #[default]
    Both,
}

impl JupyterCellRendering {
    /// Whether the code cell's source should be rendered.
    pub fn includes_source(self) -> bool {
        matches!(self, Self::Source | Self::Both)
    }

    /// Whether the code cell's saved outputs should be rendered.
    pub fn includes_outputs(self) -> bool {
        matches!(self, Self::Outputs | Self::Both)
    }
}

impl std::fmt::Display for JupyterCellRendering {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JupyterCellRendering::Source => write!(f, "source"),
            JupyterCellRendering::Outputs => write!(f, "outputs"),
            JupyterCellRendering::Both => write!(f, "both"),
        }
    }
}

impl FromStr for JupyterCellRendering {
    type Err = crate::XbergError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        parse_serde_name(s, || {
            format!("unknown Jupyter cell rendering: {s}; expected: source, outputs, both")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jupyter_cell_rendering_default_is_both() {
        assert_eq!(JupyterCellRendering::default(), JupyterCellRendering::Both);
        assert!(JupyterCellRendering::Both.includes_source());
        assert!(JupyterCellRendering::Both.includes_outputs());
        assert!(JupyterCellRendering::Source.includes_source());
        assert!(!JupyterCellRendering::Source.includes_outputs());
        assert!(!JupyterCellRendering::Outputs.includes_source());
        assert!(JupyterCellRendering::Outputs.includes_outputs());
    }

    #[test]
    fn test_jupyter_cell_rendering_from_str_and_serde() {
        assert_eq!(
            "source".parse::<JupyterCellRendering>().unwrap(),
            JupyterCellRendering::Source
        );
        assert_eq!(
            "outputs".parse::<JupyterCellRendering>().unwrap(),
            JupyterCellRendering::Outputs
        );
        assert_parse_matches_serde::<JupyterCellRendering>(
            &["source", "outputs", "both"],
            &["code", "output", "OUTPUTS", "Source"],
        );
        assert_eq!(
            "both".parse::<JupyterCellRendering>().unwrap(),
            JupyterCellRendering::Both
        );
        assert!("nope".parse::<JupyterCellRendering>().is_err());
        assert_eq!(
            serde_json::to_string(&JupyterCellRendering::Outputs).unwrap(),
            "\"outputs\""
        );
        assert_eq!(
            serde_json::from_str::<JupyterCellRendering>("\"source\"").unwrap(),
            JupyterCellRendering::Source
        );
    }

    #[test]
    fn output_format_names_and_aliases_are_exact() {
        for (name, expected) in [
            ("plain", OutputFormat::Plain),
            ("text", OutputFormat::Plain),
            ("markdown", OutputFormat::Markdown),
            ("md", OutputFormat::Markdown),
            ("djot", OutputFormat::Djot),
            ("html", OutputFormat::Html),
            ("json", OutputFormat::Json),
            ("doctags", OutputFormat::DocTags),
        ] {
            assert_eq!(name.parse::<OutputFormat>().unwrap(), expected, "{name}");
        }
        for name in [
            "PLAIN", "TEXT", "MARKDOWN", "MD", "DJOT", "Djot", "HTML", "Html", "JSON", "DOCTAGS", "DocTags",
        ] {
            assert_eq!(
                name.parse::<OutputFormat>().unwrap(),
                OutputFormat::Custom(name.to_string()),
                "{name}"
            );
        }
        assert_parse_matches_serde::<OutputFormat>(
            &[
                "plain", "text", "markdown", "md", "djot", "html", "json", "doctags", "PLAIN", "DocTags", "docx",
            ],
            &[],
        );
    }

    #[test]
    fn removed_structured_names_are_not_builtin_output_formats() {
        assert_eq!(
            "structured".parse::<OutputFormat>().unwrap(),
            OutputFormat::Custom("structured".to_string())
        );
        assert_eq!(
            "structured-ocr".parse::<OutputFormat>().unwrap(),
            OutputFormat::Custom("structured-ocr".to_string())
        );
        assert_eq!(
            serde_json::from_str::<OutputFormat>(r#""structured""#).unwrap(),
            OutputFormat::Custom("structured".to_string())
        );
    }

    #[test]
    fn test_output_format_from_str_custom() {
        let result = "docx".parse::<OutputFormat>().unwrap();
        assert_eq!(result, OutputFormat::Custom("docx".to_string()));
    }

    /// `"doctags"` must resolve to the first-class `DocTags` variant, not fall
    /// through the `Custom` catch-all — `Custom` is unvalidated (any unknown
    /// string parses successfully), so a first-class variant is the only way
    /// callers can distinguish "the real DocTags format" from a typo.
    #[test]
    fn should_parse_doctags_to_the_doctags_variant_not_custom() {
        assert_eq!("doctags".parse::<OutputFormat>().unwrap(), OutputFormat::DocTags);
        assert_ne!(
            "doctags".parse::<OutputFormat>().unwrap(),
            OutputFormat::Custom("doctags".to_string())
        );
    }

    /// A typo close to a recognized keyword must still fall back to `Custom`,
    /// not be silently coerced into a real variant.
    #[test]
    fn should_treat_typo_of_a_keyword_as_custom_not_a_real_variant() {
        let result = "markdwon".parse::<OutputFormat>().unwrap();
        assert_eq!(result, OutputFormat::Custom("markdwon".to_string()));
    }

    /// `Display`/`FromStr` must round-trip for `DocTags`, matching the pattern
    /// already established for the other built-in formats.
    #[test]
    fn should_roundtrip_doctags_through_display_and_from_str() {
        let format = OutputFormat::DocTags;
        let rendered = format.to_string();
        assert_eq!(rendered, "doctags");
        assert_eq!(rendered.parse::<OutputFormat>().unwrap(), OutputFormat::DocTags);
    }

    #[test]
    fn test_output_format_to_string() {
        assert_eq!(OutputFormat::Plain.to_string(), "plain");
        assert_eq!(OutputFormat::Markdown.to_string(), "markdown");
        assert_eq!(OutputFormat::Djot.to_string(), "djot");
        assert_eq!(OutputFormat::Html.to_string(), "html");
        assert_eq!(OutputFormat::Json.to_string(), "json");
        assert_eq!(OutputFormat::DocTags.to_string(), "doctags");
        assert_eq!(OutputFormat::Custom("docx".to_string()).to_string(), "docx");
    }

    #[test]
    fn test_output_format_default() {
        let format = OutputFormat::default();
        assert_eq!(format, OutputFormat::Markdown);
    }

    #[test]
    fn test_output_format_serde_roundtrip() {
        for format in [
            OutputFormat::Plain,
            OutputFormat::Markdown,
            OutputFormat::Djot,
            OutputFormat::Html,
            OutputFormat::Json,
            OutputFormat::DocTags,
        ] {
            let json = serde_json::to_string(&format).unwrap();
            let deserialized: OutputFormat = serde_json::from_str(&json).unwrap();
            assert_eq!(format, deserialized);
        }
    }

    #[test]
    fn test_output_format_serde_values() {
        assert_eq!(serde_json::to_string(&OutputFormat::Plain).unwrap(), "\"plain\"");
        assert_eq!(serde_json::to_string(&OutputFormat::Markdown).unwrap(), "\"markdown\"");
        assert_eq!(serde_json::to_string(&OutputFormat::Djot).unwrap(), "\"djot\"");
        assert_eq!(serde_json::to_string(&OutputFormat::Html).unwrap(), "\"html\"");
        assert_eq!(serde_json::to_string(&OutputFormat::Json).unwrap(), "\"json\"");
        assert_eq!(serde_json::to_string(&OutputFormat::DocTags).unwrap(), "\"doctags\"");
    }

    #[test]
    fn test_output_format_renderer_name() {
        assert_eq!(OutputFormat::Plain.renderer_name(), None);
        assert_eq!(OutputFormat::Markdown.renderer_name(), Some("markdown"));
        assert_eq!(OutputFormat::Html.renderer_name(), Some("html"));
        assert_eq!(OutputFormat::Djot.renderer_name(), Some("djot"));
        assert_eq!(OutputFormat::Json.renderer_name(), Some("json"));
        assert_eq!(OutputFormat::DocTags.renderer_name(), Some("doctags"));
        assert_eq!(OutputFormat::Custom("docx".to_string()).renderer_name(), Some("docx"));
    }
}

//! Djot content conversion and HTML rendering APIs.
//!
//! Provides public APIs for converting between different representations:
//! - ExtractedDocument to djot markup
//! - Djot markup to HTML

#[cfg(test)]
use jotdown::Parser;
#[cfg(test)]
use std::borrow::Cow;

/// Convert any ExtractedDocument to djot format.
///
/// This function wraps the plain text content of an `ExtractedDocument` in djot paragraphs.
///
/// # Arguments
///
/// * `result` - The ExtractedDocument to convert
///
/// # Returns
///
/// A `Result` containing the djot markup string
///
/// # Example
///
/// ```ignore
/// let result = extractor.extract_bytes(bytes, "text/plain", &config).await?;
/// let djot_markup = extraction_result_to_djot(&result)?;
/// ```
#[cfg_attr(alef, alef(skip))]
pub fn extraction_result_to_djot(result: &crate::types::ExtractedDocument) -> crate::Result<String> {
    let mut output = String::new();

    // `ExtractedDocument::content` carries no LF-only guarantee: `render_plain`
    // copies each element's text verbatim (crate::rendering::plain) and the
    // `pre_rendered_content` path bypasses rendering entirely, so a CRLF-authored
    // source (e.g. a Windows-authored code file) reaches here with `\r\n` intact.
    // Splitting raw emits the whole document as one djot paragraph (#316). ~keep
    let content = crate::extraction::transform::normalize_line_endings(&result.content);
    let paragraphs: Vec<&str> = content.split("\n\n").collect();

    for para in paragraphs {
        let trimmed = para.trim();
        if !trimmed.is_empty() {
            output.push_str(trimmed);
            output.push_str("\n\n");
        }
    }

    Ok(output)
}

/// Render djot content to HTML.
///
/// This function takes djot source text and renders it to HTML using jotdown's
/// built-in HTML renderer.
///
/// # Arguments
///
/// * `djot_source` - The djot markup text to render
///
/// # Returns
///
/// A `Result` containing the rendered HTML string
///
/// # Example
///
/// ```ignore
/// let djot = "# Hello\n\nThis is *bold* and _italic_.";
/// let html = djot_to_html(djot)?;
/// assert!(html.contains("<h1>"));
/// assert!(html.contains("<strong>"));
/// assert!(html.contains("<em>"));
/// ```
#[cfg(test)]
pub(crate) fn djot_to_html(djot_source: &str) -> crate::Result<String> {
    let parser = Parser::new(djot_source);
    let html = jotdown::html::render_to_string(parser);
    Ok(html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ExtractedDocument;

    #[test]
    fn should_write_each_paragraph_of_a_plain_text_result() {
        let result = ExtractedDocument {
            content: "Paragraph one\n\nParagraph two".to_string(),
            mime_type: Cow::Borrowed("text/plain"),
            ..Default::default()
        };

        let markup = extraction_result_to_djot(&result).expect("Should convert");
        assert!(markup.contains("Paragraph one"));
        assert!(markup.contains("Paragraph two"));
    }

    #[test]
    fn test_djot_to_html_heading() {
        let djot = "# Hello";
        let html = djot_to_html(djot).expect("Should render");
        assert!(html.contains("<h1>") || html.contains("<H1>"));
    }

    #[test]
    fn test_djot_to_html_formatting() {
        let djot = "This is *bold* and _italic_.";
        let html = djot_to_html(djot).expect("Should render");
        assert!(html.contains("<strong>") || html.contains("<em>"));
    }
}

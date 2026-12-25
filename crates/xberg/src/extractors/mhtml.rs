//! MHTML (`.mht`, `.mhtml`) extractor: a web page saved as a MIME `multipart/related` message.
//!
//! The HTML body is decoded by the MIME parser and read by the HTML extractor. Resources the
//! page refers to by `cid:` or `Content-Location` are not read.

use crate::Result;
use crate::core::config::ExtractionConfig;
use crate::extractors::html::HtmlExtractor;
use crate::plugins::{InternalDocumentExtractor, Plugin};
use crate::types::internal::InternalDocument;
use async_trait::async_trait;

const MHTML_MIME_TYPE: &str = "multipart/related";
const HTML_MIME_TYPE: &str = "text/html";

/// MHTML web archive extractor.
#[cfg_attr(alef, alef(skip))]
pub struct MhtmlExtractor;

impl MhtmlExtractor {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl Default for MhtmlExtractor {
    fn default() -> Self {
        Self::new()
    }
}

/// The page's HTML and the subject the saving browser gave it.
fn page_of(content: &[u8]) -> Result<(String, Option<String>)> {
    let parsed = mail_parser::MessageParser::default()
        .parse(content)
        .ok_or_else(|| crate::XbergError::parsing("MHTML input is not a MIME message".to_string()))?;
    let message = parsed.root();
    // `html_bodies` would also turn a plain text body into HTML. ~keep
    let html: Vec<String> = message
        .html_body()
        .filter(|part| matches!(part.kind(), mail_parser::PartKind::Html))
        .filter_map(|part| part.text().map(std::borrow::Cow::into_owned))
        .collect();
    if html.is_empty() {
        return Err(crate::XbergError::parsing("MHTML input has no HTML page".to_string()));
    }
    Ok((html.join("\n"), message.subject().map(|subject| subject.to_string())))
}

impl Plugin for MhtmlExtractor {
    fn name(&self) -> &str {
        "mhtml-extractor"
    }

    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    fn initialize(&self) -> Result<()> {
        Ok(())
    }

    fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl InternalDocumentExtractor for MhtmlExtractor {
    async fn extract_content(
        &self,
        content: &[u8],
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_page(content, None, mime_type, config).await
    }

    async fn extract_shared(
        &self,
        content: bytes::Bytes,
        mime_type: &str,
        config: &ExtractionConfig,
    ) -> Result<InternalDocument> {
        extract_page(&content, Some(content.clone()), mime_type, config).await
    }

    fn supported_mime_types(&self) -> &[&str] {
        &[MHTML_MIME_TYPE]
    }

    fn priority(&self) -> i32 {
        50
    }
}

async fn extract_page(
    content: &[u8],
    owned: Option<bytes::Bytes>,
    mime_type: &str,
    config: &ExtractionConfig,
) -> Result<InternalDocument> {
    let (html, subject) = crate::core::runtime::offload_cpu(
        content.len(),
        || {
            let content = crate::core::io::owned_or_copy(owned, content);
            move || page_of(&content)
        },
        || page_of(content),
    )
    .await?;
    let mut document = HtmlExtractor::new()
        .extract_content(html.as_bytes(), HTML_MIME_TYPE, config)
        .await?;
    document.mime_type = mime_type.to_string();
    if document.metadata.title.is_none() {
        document.metadata.title = subject;
    }
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "From: <Saved by a browser>\r\nSubject: Saved page\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/related; type=\"text/html\"; boundary=\"page\"\r\n\r\n\
        --page\r\nContent-Type: text/html; charset=windows-1252\r\nContent-Transfer-Encoding: quoted-printable\r\n\
        Content-Location: http://example.invalid/\r\n\r\n\
        <html><body><p>Caf=E9 opening hours</p></body></html>\r\n--page--\r\n";

    #[tokio::test]
    async fn should_extract_the_decoded_page_of_a_web_archive() {
        let document = MhtmlExtractor::new()
            .extract_content(PAGE.as_bytes(), MHTML_MIME_TYPE, &ExtractionConfig::default())
            .await
            .expect("MHTML extraction succeeds");

        assert_eq!(document.mime_type, MHTML_MIME_TYPE);
        assert_eq!(document.metadata.title.as_deref(), Some("Saved page"));
        let text: Vec<&str> = document.elements.iter().map(|element| element.text.as_str()).collect();
        assert_eq!(text, ["Café opening hours"]);
    }

    #[test]
    fn should_reject_a_message_without_a_page() {
        let text_only = "Subject: Note\r\nMIME-Version: 1.0\r\n\
            Content-Type: multipart/related; boundary=\"page\"\r\n\r\n\
            --page\r\nContent-Type: text/plain\r\n\r\nOnly text\r\n--page--\r\n";

        let error = page_of(text_only.as_bytes()).expect_err("a message without HTML has no page");

        assert!(
            matches!(&error, crate::XbergError::Parsing { message, .. } if message == "MHTML input has no HTML page"),
            "{error:?}"
        );
    }
}

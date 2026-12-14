//! DeepSeek hosted OCR API backend (`https://api-docs.deepseek.com/guides/ocr/`).
//!
//! Registered under the backend name `"deepseek-api"`. Sends page images via
//! `multipart/form-data` to `POST {base_url}/v1/tools/ocr` and parses the
//! `ocr.result` JSON payload (trimming any keep-alive whitespace emitted before
//! the JSON body).
//!
//! ## Configuration
//!
//! Environment variables (also loaded from `.env`):
//! - `DEEPSEEK_API_KEY`: Bearer token for DeepSeek API (required unless overridden in `backend_options.api_key`).
//! - `DEEPSEEK_BASE_URL`: Optional base URL override (default: `https://api.deepseek.com`).
//!
//! Optional per-request `ocr.backend_options`:
//! ```json
//! {
//!   "purpose": "rich_layout_recognition",
//!   "base_url": "https://api.deepseek.com",
//!   "api_key": "sk-...",
//!   "timeout_secs": 300
//! }
//! ```
//!
//! Supported `purpose` values:
//! - `"text_recognition"` *(default)*
//! - `"rich_layout_recognition"`

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use xberg::core::config::OcrConfig;
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend};
use xberg::types::{ExtractedDocument, ProcessingWarning};
use xberg::{Result, XbergError};

use crate::config::{env_var, load_dotenv_map};

/// Registered name of the DeepSeek hosted OCR API backend.
pub const DEEPSEEK_API_BACKEND_NAME: &str = "deepseek-api";

/// Default DeepSeek API base URL.
pub const DEFAULT_DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";

/// Default DeepSeek OCR recognition purpose.
pub const DEFAULT_DEEPSEEK_PURPOSE: &str = "text_recognition";

/// Default request timeout in seconds for DeepSeek OCR API calls.
pub const DEFAULT_DEEPSEEK_TIMEOUT_SECS: u64 = 300;

/// Valid `purpose` values accepted by DeepSeek `/v1/tools/ocr`.
const VALID_PURPOSES: &[&str] = &["text_recognition", "rich_layout_recognition"];

/// Runtime options parsed from `OcrConfig::backend_options`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DeepseekApiOptions {
    /// Recognition mode: `"text_recognition"` (default) or `"rich_layout_recognition"`.
    pub purpose: Option<String>,
    /// Optional base URL override (e.g., `https://api.deepseek.com` or proxy base; `/v1/tools/ocr` is appended).
    pub base_url: Option<String>,
    /// Optional exact full OCR endpoint URL override (used verbatim; takes precedence over `base_url` / `DEEPSEEK_OCR_URL`).
    pub endpoint_url: Option<String>,
    /// Optional API key override (takes precedence over `DEEPSEEK_API_KEY`).
    pub api_key: Option<String>,
    /// Optional HTTP request timeout in seconds (default: 300).
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct DeepseekOcrResponse {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    purpose: Option<String>,
    #[serde(default)]
    page_count: Option<u64>,
    #[serde(default)]
    pages: Vec<DeepseekOcrPage>,
    #[serde(default)]
    usage: Option<DeepseekOcrUsage>,
}

#[derive(Debug, Deserialize)]
struct DeepseekOcrPage {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    text: String,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize, serde::Serialize)]
struct DeepseekOcrUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    total_tokens: Option<u64>,
}

/// DeepSeek hosted OCR API (`POST /v1/tools/ocr`) backend implementing [`OcrBackend`].
pub struct DeepseekApiOcrBackend {
    client: reqwest::Client,
    default_base_url: Option<String>,
    default_api_key: Option<String>,
}

impl std::fmt::Debug for DeepseekApiOcrBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeepseekApiOcrBackend")
            .field("default_base_url", &self.default_base_url)
            .field(
                "default_api_key",
                &self.default_api_key.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

impl Default for DeepseekApiOcrBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DeepseekApiOcrBackend {
    /// Create a backend that resolves `DEEPSEEK_API_KEY` and `DEEPSEEK_BASE_URL`
    /// dynamically from environment / `.env` or per-request `backend_options`.
    #[must_use]
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            default_base_url: None,
            default_api_key: None,
        }
    }

    /// Create a backend with explicit default endpoint and API key (useful for tests or custom workers).
    #[must_use]
    pub fn with_defaults(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let mut backend = Self::new();
        backend.default_base_url = Some(base_url.into());
        backend.default_api_key = Some(api_key.into());
        backend
    }

    fn resolve_options(&self, config: &OcrConfig) -> Result<(String, String, String, Duration)> {
        let opts: DeepseekApiOptions = match config.backend_options.as_ref() {
            Some(val) => serde_json::from_value(val.clone()).map_err(|e| {
                XbergError::validation(format!("invalid deepseek-api backend_options: {e}"))
            })?,
            None => DeepseekApiOptions::default(),
        };

        let purpose = opts
            .purpose
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_DEEPSEEK_PURPOSE)
            .to_string();
        if !VALID_PURPOSES.contains(&purpose.as_str()) {
            return Err(XbergError::validation(format!(
                "invalid deepseek-api backend_options.purpose '{purpose}': expected one of {}",
                VALID_PURPOSES.join(", ")
            )));
        }

        let dotenv = load_dotenv_map();

        let api_key = opts
            .api_key
            .filter(|v| !v.trim().is_empty())
            .or_else(|| self.default_api_key.clone())
            .or_else(|| env_var("DEEPSEEK_API_KEY", &dotenv))
            .ok_or_else(|| {
                XbergError::validation(
                    "deepseek-api requires DEEPSEEK_API_KEY in environment/.env or ocr.backend_options.api_key"
                        .to_string(),
                )
            })?;

        let endpoint = if let Some(exact) = opts
            .endpoint_url
            .filter(|v| !v.trim().is_empty())
            .or_else(|| env_var("DEEPSEEK_OCR_URL", &dotenv))
        {
            exact.trim().to_string()
        } else {
            let raw_base = opts
                .base_url
                .filter(|v| !v.trim().is_empty())
                .or_else(|| self.default_base_url.clone())
                .or_else(|| env_var("DEEPSEEK_BASE_URL", &dotenv))
                .unwrap_or_else(|| DEFAULT_DEEPSEEK_BASE_URL.to_string());
            build_ocr_endpoint(&raw_base)
        };
        let timeout_secs = opts.timeout_secs.unwrap_or(DEFAULT_DEEPSEEK_TIMEOUT_SECS).max(5);

        Ok((endpoint, api_key, purpose, Duration::from_secs(timeout_secs)))
    }
}

/// Normalize a base URL to the `/v1/tools/ocr` endpoint without duplicating `/v1`.
pub(crate) fn build_ocr_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/v1/tools/ocr") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/tools/ocr")
    } else {
        format!("{trimmed}/v1/tools/ocr")
    }
}

/// Sniff filename and MIME type from raw image/document magic bytes for multipart upload.
fn sniff_file_part_meta(bytes: &[u8]) -> (&'static str, &'static str) {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        ("page.png", "image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        ("page.jpg", "image/jpeg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        ("page.webp", "image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        ("page.gif", "image/gif")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        ("page.tiff", "image/tiff")
    } else if bytes.starts_with(b"BM") {
        ("page.bmp", "image/bmp")
    } else if bytes.starts_with(b"%PDF-") {
        ("document.pdf", "application/pdf")
    } else {
        ("page.png", "image/png")
    }
}

impl Plugin for DeepseekApiOcrBackend {
    fn name(&self) -> &str {
        DEEPSEEK_API_BACKEND_NAME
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

#[async_trait]
impl OcrBackend for DeepseekApiOcrBackend {
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        if image_bytes.is_empty() {
            return Err(XbergError::validation(
                "deepseek-api received empty image bytes".to_string(),
            ));
        }

        let (endpoint, api_key, purpose, timeout) = self.resolve_options(config)?;
        let (filename, mime) = sniff_file_part_meta(image_bytes);

        let file_part = Part::bytes(image_bytes.to_vec())
            .file_name(filename)
            .mime_str(mime)
            .map_err(|e| XbergError::validation(format!("invalid multipart MIME '{mime}': {e}")))?;

        let form = Form::new()
            .text("purpose", purpose.clone())
            .part("file", file_part);

        let response = self
            .client
            .post(&endpoint)
            .bearer_auth(&api_key)
            .timeout(timeout)
            .multipart(form)
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("deepseek-api network/timeout error: {e}")))?;

        let status = response.status();
        let body_text = response
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("deepseek-api response body read failed: {e}")))?;

        if !status.is_success() {
            let preview: String = body_text.trim().chars().take(400).collect();
            let code = status.as_u16();
            // Client/auth/payload errors are permanent (non-retryable in Temporal);
            // 408/429/5xx are transient and retried automatically with backoff.
            if (400..500).contains(&code) && code != 408 && code != 429 {
                return Err(XbergError::validation(format!(
                    "deepseek-api rejected request with HTTP {code}: {preview}"
                )));
            }
            return Err(XbergError::Other(format!(
                "deepseek-api transient HTTP {code}: {preview}"
            )));
        }

        // DeepSeek may emit keep-alive whitespace/newlines before the final JSON payload.
        let trimmed = body_text.trim();
        let mut parsed: DeepseekOcrResponse = serde_json::from_str(trimmed).map_err(|e| {
            let preview: String = trimmed.chars().take(200).collect();
            XbergError::Other(format!(
                "deepseek-api returned invalid JSON ({e}): {preview}"
            ))
        })?;

        parsed.pages.sort_by_key(|p| p.index);

        let mut warnings = Vec::new();
        let mut page_texts = Vec::with_capacity(parsed.pages.len());
        for page in &parsed.pages {
            if page.finish_reason.as_deref() == Some("length") {
                warnings.push(ProcessingWarning {
                    source: Cow::Borrowed(DEEPSEEK_API_BACKEND_NAME),
                    message: Cow::Owned(format!(
                        "DeepSeek OCR page {} reached output token limit (finish_reason=length)",
                        page.index
                    )),
                });
            }
            if !page.text.is_empty() {
                page_texts.push(page.text.as_str());
            }
        }

        let mut doc = ExtractedDocument::default();
        doc.content = page_texts.join("\n\n");
        doc.mime_type = Cow::Borrowed("text/plain");
        doc.processing_warnings = warnings;
        if let Some(id) = parsed.id {
            doc.metadata
                .additional
                .insert(Cow::Borrowed("deepseek_ocr_id"), serde_json::json!(id));
        }
        doc.metadata.additional.insert(
            Cow::Borrowed("deepseek_ocr_purpose"),
            serde_json::json!(parsed.purpose.unwrap_or(purpose)),
        );
        if let Some(page_count) = parsed.page_count {
            doc.metadata.additional.insert(
                Cow::Borrowed("deepseek_ocr_page_count"),
                serde_json::json!(page_count),
            );
        }
        if let Some(usage) = parsed.usage
            && let Ok(usage_json) = serde_json::to_value(usage)
        {
            doc.metadata
                .additional
                .insert(Cow::Borrowed("deepseek_ocr_usage"), usage_json);
        }

        Ok(doc)
    }

    fn supports_language(&self, _lang: &str) -> bool {
        true
    }

    fn backend_type(&self) -> OcrBackendType {
        OcrBackendType::Custom
    }
}

/// Register the built-in `"deepseek-api"` OCR backend with Xberg's global OCR registry.
///
/// Safe to call repeatedly across worker restarts; overwrites any prior registration
/// under `"deepseek-api"`.
pub fn register_deepseek_api_ocr_backend() -> Result<()> {
    register_ocr_backend(Arc::new(DeepseekApiOcrBackend::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_server(
        status_line: &'static str,
        response_body: String,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = socket.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&buf[..header_end]);
                    let content_len = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if buf.len() >= header_end + 4 + content_len {
                        break;
                    }
                }
            }
            let reply = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn endpoint_normalization_handles_v1_variants() {
        assert_eq!(
            build_ocr_endpoint("https://api.deepseek.com"),
            "https://api.deepseek.com/v1/tools/ocr"
        );
        assert_eq!(
            build_ocr_endpoint("https://api.deepseek.com/"),
            "https://api.deepseek.com/v1/tools/ocr"
        );
        assert_eq!(
            build_ocr_endpoint("https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1/tools/ocr"
        );
        assert_eq!(
            build_ocr_endpoint("https://proxy.internal/v1/tools/ocr"),
            "https://proxy.internal/v1/tools/ocr"
        );
    }

    #[tokio::test]
    async fn parses_keepalive_whitespace_sorts_pages_and_warns_on_length() {
        let body = "\n\n   \n{\"id\":\"ocr-123\",\"object\":\"ocr.result\",\"created\":1717158000,\"purpose\":\"rich_layout_recognition\",\"page_count\":2,\"pages\":[{\"index\":1,\"text\":\"Second page\",\"finish_reason\":\"length\"},{\"index\":0,\"text\":\"First page\",\"finish_reason\":\"stop\"}],\"usage\":{\"input_tokens\":100,\"output_tokens\":25,\"total_tokens\":125}}".to_string();
        let (base_url, req_task) = spawn_mock_server("200 OK", body).await;

        let backend = DeepseekApiOcrBackend::with_defaults(base_url, "sk-test-key");
        let mut cfg = OcrConfig::default();
        cfg.backend = DEEPSEEK_API_BACKEND_NAME.to_string();
        cfg.backend_options = Some(serde_json::json!({
            "purpose": "rich_layout_recognition"
        }));

        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-payload";
        let doc = backend.process_image(png_bytes, &cfg).await.unwrap();
        let raw_req = req_task.await.unwrap();

        assert!(raw_req.contains("POST /v1/tools/ocr HTTP/1.1"));
        assert!(raw_req.to_ascii_lowercase().contains("authorization: bearer sk-test-key"));
        assert!(raw_req.contains("rich_layout_recognition"));
        assert!(raw_req.contains("filename=\"page.png\""));
        assert_eq!(doc.content, "First page\n\nSecond page");
        assert_eq!(doc.processing_warnings.len(), 1);
        assert!(doc.processing_warnings[0].message.contains("page 1"));
        assert_eq!(
            doc.metadata.additional.get("deepseek_ocr_id"),
            Some(&serde_json::json!("ocr-123"))
        );
        assert_eq!(
            doc.metadata.additional.get("deepseek_ocr_usage"),
            Some(&serde_json::json!({
                "input_tokens": 100,
                "output_tokens": 25,
                "total_tokens": 125
            }))
        );
    }

    #[tokio::test]
    async fn maps_http_401_to_validation_and_429_to_retryable_other() {
        let (url_401, _) = spawn_mock_server("401 Unauthorized", "{\"error\":\"bad key\"}".to_string()).await;
        let backend_401 = DeepseekApiOcrBackend::with_defaults(url_401, "sk-bad");
        let err_401 = backend_401
            .process_image(b"\x89PNG\r\n\x1a\n123", &OcrConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err_401, XbergError::Validation { .. }));

        let (url_429, _) = spawn_mock_server("429 Too Many Requests", "{\"error\":\"rate limit\"}".to_string()).await;
        let backend_429 = DeepseekApiOcrBackend::with_defaults(url_429, "sk-ok");
        let err_429 = backend_429
            .process_image(b"\x89PNG\r\n\x1a\n123", &OcrConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err_429, XbergError::Other(_)));
    }

    #[tokio::test]
    async fn rejects_invalid_purpose_without_network_call() {
        let backend = DeepseekApiOcrBackend::with_defaults("http://127.0.0.1:1", "sk-ok");
        let mut cfg = OcrConfig::default();
        cfg.backend_options = Some(serde_json::json!({ "purpose": "bogus_mode" }));
        let err = backend
            .process_image(b"\x89PNG\r\n\x1a\n123", &cfg)
            .await
            .unwrap_err();
        assert!(matches!(err, XbergError::Validation { .. }));
    }
}

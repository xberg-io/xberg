//! Google Cloud Document AI OCR backend (`processDocument`).
//!
//! Registered under the backend name `"gcp-documentai"`. Calls
//! `POST https://{location}-documentai.googleapis.com/v1/projects/{project_id}/locations/{location}/processors/{processor_id}:process`
//! (or a pinned `processor_version`) with `rawDocument` base64 bytes and supports
//! both static/service-account credentials and cloud workload identity (ADC):
//!
//! 1. Per-request `ocr.backend_options.access_token` or `GCP_DOCUMENTAI_ACCESS_TOKEN` env/`.env`
//! 2. Service Account JSON key (`backend_options.credentials_path` or `GOOGLE_APPLICATION_CREDENTIALS`)
//!    signed locally as an RS256 JWT (via `ring`) and exchanged at `token_uri`
//! 3. GCP Workload Identity / ADC Metadata Server (`http://metadata.google.internal`,
//!    overridable via `GCP_METADATA_ENDPOINT`) on GKE, GCE, and Cloud Run
//!
//! ## Configuration (`ocr.backend_options`)
//!
//! ```json
//! {
//!   "project_id": "my-gcp-project",
//!   "location": "us",
//!   "processor_id": "1234567890abcdef",
//!   "processor_version": "rc",
//!   "skip_human_review": true,
//!   "imageless_mode": false,
//!   "timeout_secs": 180
//! }
//! ```

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use jiff::Timestamp;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use tokio::sync::RwLock;
use xberg::core::config::OcrConfig;
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend};
use xberg::types::{ExtractedDocument, Table};
use xberg::{Result, XbergError};

use crate::config::{env_var, load_dotenv_map};

/// Registered name of the Google Cloud Document AI OCR backend.
pub const GCP_DOCUMENTAI_BACKEND_NAME: &str = "gcp-documentai";

/// Default Document AI regional location (`us`, `eu`, `asia`).
pub const DEFAULT_GCP_LOCATION: &str = "us";

/// Default OAuth2 token endpoint for Google Service Account JWT exchanges.
pub const DEFAULT_GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// OAuth2 scope requested for Document AI API calls.
const GOOGLE_CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

/// Default HTTP request timeout in seconds for Document AI API calls.
pub const DEFAULT_DOCUMENTAI_TIMEOUT_SECS: u64 = 180;

/// Runtime options parsed from `OcrConfig::backend_options`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GcpDocumentAiOptions {
    /// GCP project ID (fallback: `GCP_DOCUMENTAI_PROJECT_ID` -> `GOOGLE_CLOUD_PROJECT`).
    pub project_id: Option<String>,
    /// Processor location (`"us"`, `"eu"`, `"asia"`, etc.; fallback: `GCP_DOCUMENTAI_LOCATION` -> `"us"`).
    pub location: Option<String>,
    /// Document AI processor ID (fallback: `GCP_DOCUMENTAI_PROCESSOR_ID`).
    pub processor_id: Option<String>,
    /// Optional processor version ID (fallback: `GCP_DOCUMENTAI_PROCESSOR_VERSION`).
    pub processor_version: Option<String>,
    /// Optional full endpoint override (for proxies or local mock tests).
    pub endpoint_url: Option<String>,
    /// Optional static OAuth2 bearer access token override.
    pub access_token: Option<String>,
    /// Optional path to a GCP credentials JSON file (`service_account`, `authorized_user`,
    /// or `external_account` WIF; fallback: `GOOGLE_APPLICATION_CREDENTIALS` -> `~/.config/gcloud/application_default_credentials.json`).
    pub credentials_path: Option<String>,
    /// Optional GCP quota project ID sent via `x-goog-user-project` (auto-detected from ADC JSON when present).
    pub quota_project_id: Option<String>,
    /// Skip Human-in-the-Loop review (default: `true`).
    pub skip_human_review: Option<bool>,
    /// Enable imageless mode for higher page limits when supported (default: `false`).
    pub imageless_mode: Option<bool>,
    /// Optional HTTP request timeout in seconds (default: 180).
    pub timeout_secs: Option<u64>,
}

#[derive(Clone)]
struct CachedToken {
    access_token: String,
    quota_project_id: Option<String>,
    expires_at: Instant,
}

impl CachedToken {
    fn is_fresh(&self) -> bool {
        Instant::now() + Duration::from_secs(60) < self.expires_at
    }
}

#[derive(Debug, Deserialize)]
struct ServiceAccountJson {
    client_email: String,
    private_key: String,
    #[serde(default)]
    token_uri: Option<String>,
    #[serde(default)]
    quota_project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AuthorizedUserJson {
    client_id: String,
    client_secret: String,
    refresh_token: String,
    #[serde(default)]
    token_uri: Option<String>,
    #[serde(default)]
    quota_project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ExternalAccountJson {
    audience: String,
    subject_token_type: String,
    #[serde(default)]
    token_url: Option<String>,
    credential_source: ExternalCredentialSource,
    #[serde(default)]
    service_account_impersonation_url: Option<String>,
    #[serde(default)]
    quota_project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ExternalCredentialSource {
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    format: Option<ExternalTokenFormat>,
}

#[derive(Debug, Deserialize)]
struct ExternalTokenFormat {
    #[serde(rename = "type", default)]
    format_type: String,
    #[serde(default)]
    subject_token_field_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImpersonationTokenResponse {
    access_token: String,
    #[serde(default)]
    expire_time: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default = "default_expires_in")]
    expires_in: u64,
}

fn default_expires_in() -> u64 {
    3600
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProcessDocumentResponse {
    #[serde(default)]
    document: Option<DocumentAiDocument>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiDocument {
    #[serde(default)]
    text: String,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    pages: Vec<DocumentAiPage>,
    #[serde(default)]
    entities: Vec<DocumentAiEntity>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiPage {
    #[serde(default)]
    tables: Vec<DocumentAiTable>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiTable {
    #[serde(default)]
    header_rows: Vec<DocumentAiTableRow>,
    #[serde(default)]
    body_rows: Vec<DocumentAiTableRow>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiTableRow {
    #[serde(default)]
    cells: Vec<DocumentAiTableCell>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiTableCell {
    #[serde(default)]
    layout: Option<DocumentAiLayout>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiLayout {
    #[serde(default)]
    text_anchor: Option<DocumentAiTextAnchor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiTextAnchor {
    #[serde(default)]
    text_segments: Vec<DocumentAiTextSegment>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiTextSegment {
    #[serde(default)]
    start_index: Option<StringOrU64>,
    #[serde(default)]
    end_index: Option<StringOrU64>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StringOrU64 {
    Str(String),
    Num(u64),
}

impl StringOrU64 {
    fn as_usize(&self) -> usize {
        match self {
            Self::Str(s) => s.trim().parse::<usize>().unwrap_or(0),
            Self::Num(n) => usize::try_from(*n).unwrap_or(usize::MAX),
        }
    }
}

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DocumentAiEntity {
    #[serde(rename = "type", default)]
    entity_type: String,
    #[serde(default)]
    mention_text: String,
    #[serde(default)]
    confidence: Option<f64>,
}

/// Google Cloud Document AI (`processDocument`) OCR backend.
pub struct GcpDocumentAiOcrBackend {
    client: reqwest::Client,
    default_endpoint_url: Option<String>,
    default_access_token: Option<String>,
    cached_token: RwLock<Option<CachedToken>>,
}

impl std::fmt::Debug for GcpDocumentAiOcrBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GcpDocumentAiOcrBackend")
            .field("default_endpoint_url", &self.default_endpoint_url)
            .field("has_default_access_token", &self.default_access_token.is_some())
            .finish()
    }
}

impl Default for GcpDocumentAiOcrBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl GcpDocumentAiOcrBackend {
    /// Create a backend that resolves processor endpoint and OAuth2 credentials
    /// dynamically from `backend_options`, env/`.env`, Service Account JSON, or GCP ADC metadata.
    #[must_use]
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            default_endpoint_url: None,
            default_access_token: None,
            cached_token: RwLock::new(None),
        }
    }

    /// Create a backend with an explicit endpoint URL and static bearer token (useful for tests).
    #[must_use]
    pub fn with_defaults(endpoint_url: impl Into<String>, access_token: impl Into<String>) -> Self {
        let mut backend = Self::new();
        backend.default_endpoint_url = Some(endpoint_url.into());
        backend.default_access_token = Some(access_token.into());
        backend
    }

    async fn resolve_bearer_token(
        &self,
        opts: &GcpDocumentAiOptions,
        dotenv: &HashMap<String, String>,
    ) -> Result<(String, Option<String>)> {
        // 1. Per-request explicit bearer token
        if let Some(tok) = opts.access_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Ok((tok.to_string(), None));
        }

        // 2. Explicit builder default
        if let Some(ref tok) = self.default_access_token {
            return Ok((tok.clone(), None));
        }

        // 3. Static environment / .env bearer token
        if let Some(tok) = env_var("GCP_DOCUMENTAI_ACCESS_TOKEN", dotenv) {
            return Ok((tok, None));
        }

        // 4. Cached OAuth2 token (Service Account, authorized_user ADC, external_account WIF, or Metadata Server)
        {
            let guard = self.cached_token.read().await;
            if let Some(ref cached) = *guard
                && cached.is_fresh()
            {
                return Ok((cached.access_token.clone(), cached.quota_project_id.clone()));
            }
        }

        // 5. Explicit credentials JSON path (backend_options.credentials_path or GOOGLE_APPLICATION_CREDENTIALS)
        //    OR well-known local gcloud ADC file (~/.config/gcloud/application_default_credentials.json)
        let explicit_path = opts
            .credentials_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| env_var("GOOGLE_APPLICATION_CREDENTIALS", dotenv).map(PathBuf::from));

        if let Some(cred_path) = explicit_path {
            let cached = self.exchange_credentials_file(&cred_path).await?;
            let result = (cached.access_token.clone(), cached.quota_project_id.clone());
            *self.cached_token.write().await = Some(cached);
            return Ok(result);
        }

        if let Some(adc_path) = default_gcloud_adc_path(dotenv)
            && adc_path.is_file()
        {
            let cached = self.exchange_credentials_file(&adc_path).await?;
            let result = (cached.access_token.clone(), cached.quota_project_id.clone());
            *self.cached_token.write().await = Some(cached);
            return Ok(result);
        }

        // 6. GCP Metadata Server ADC (GKE Workload Identity, GCE, Cloud Run)
        match self.fetch_metadata_adc_token(dotenv).await {
            Ok(cached) => {
                let result = (cached.access_token.clone(), cached.quota_project_id.clone());
                *self.cached_token.write().await = Some(cached);
                Ok(result)
            }
            Err(adc_err) => Err(XbergError::validation(format!(
                "gcp-documentai credentials not found: set GCP_DOCUMENTAI_ACCESS_TOKEN, GOOGLE_APPLICATION_CREDENTIALS (service_account / authorized_user / external_account WIF JSON), run `gcloud auth application-default login`, or run with GCP Workload Identity ({adc_err})"
            ))),
        }
    }

    async fn exchange_credentials_file(&self, path: &std::path::Path) -> Result<CachedToken> {
        let display = path.display();
        let raw = tokio::fs::read_to_string(path).await.map_err(|e| {
            XbergError::validation(format!(
                "failed to read GCP credentials file '{display}': {e}"
            ))
        })?;
        let raw_json: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
            XbergError::validation(format!(
                "invalid GCP credentials JSON in '{display}': {e}"
            ))
        })?;
        let cred_type = raw_json
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("service_account");

        match cred_type {
            "service_account" => {
                let sa: ServiceAccountJson = serde_json::from_value(raw_json).map_err(|e| {
                    XbergError::validation(format!("invalid service_account JSON in '{display}': {e}"))
                })?;
                self.exchange_service_account(sa).await
            }
            "authorized_user" => {
                let user: AuthorizedUserJson = serde_json::from_value(raw_json).map_err(|e| {
                    XbergError::validation(format!("invalid authorized_user JSON in '{display}': {e}"))
                })?;
                self.exchange_authorized_user(user).await
            }
            "external_account" => {
                let ext: ExternalAccountJson = serde_json::from_value(raw_json).map_err(|e| {
                    XbergError::validation(format!("invalid external_account WIF JSON in '{display}': {e}"))
                })?;
                self.exchange_external_account_wif(ext).await
            }
            other => Err(XbergError::validation(format!(
                "unsupported GCP credentials type '{other}' in '{display}' (expected service_account, authorized_user, or external_account)"
            ))),
        }
    }

    async fn exchange_service_account(&self, sa: ServiceAccountJson) -> Result<CachedToken> {
        let token_uri = sa
            .token_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GOOGLE_TOKEN_URI);

        let assertion = build_service_account_jwt(&sa.client_email, &sa.private_key, token_uri, Timestamp::now())?;

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer")
            .append_pair("assertion", assertion.as_str())
            .finish();

        self.post_oauth_form(token_uri, form_body, sa.quota_project_id, "service account")
            .await
    }

    async fn exchange_authorized_user(&self, user: AuthorizedUserJson) -> Result<CachedToken> {
        let token_uri = user
            .token_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_GOOGLE_TOKEN_URI);

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "refresh_token")
            .append_pair("client_id", user.client_id.trim())
            .append_pair("client_secret", user.client_secret.trim())
            .append_pair("refresh_token", user.refresh_token.trim())
            .finish();

        self.post_oauth_form(token_uri, form_body, user.quota_project_id, "authorized_user ADC")
            .await
    }

    async fn exchange_external_account_wif(&self, ext: ExternalAccountJson) -> Result<CachedToken> {
        let subject_token = self.load_wif_subject_token(&ext.credential_source).await?;
        let token_url = ext
            .token_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://sts.googleapis.com/v1/token");

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange")
            .append_pair("audience", ext.audience.trim())
            .append_pair("scope", GOOGLE_CLOUD_PLATFORM_SCOPE)
            .append_pair("requested_token_type", "urn:ietf:params:oauth:token-type:access_token")
            .append_pair("subject_token", subject_token.trim())
            .append_pair("subject_token_type", ext.subject_token_type.trim())
            .finish();

        let sts_token = self
            .post_oauth_form(token_url, form_body, ext.quota_project_id.clone(), "external_account WIF STS")
            .await?;

        let Some(imp_url) = ext
            .service_account_impersonation_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(sts_token);
        };

        let imp_body = serde_json::to_vec(&serde_json::json!({
            "scope": [GOOGLE_CLOUD_PLATFORM_SCOPE],
        }))
        .map_err(|e| XbergError::Other(format!("WIF impersonation request encode failed: {e}")))?;

        let resp = self
            .client
            .post(imp_url)
            .bearer_auth(&sts_token.access_token)
            .header("content-type", "application/json")
            .timeout(Duration::from_secs(15))
            .body(imp_body)
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("GCP WIF service account impersonation failed: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("GCP WIF impersonation response read failed: {e}")))?;
        if !status.is_success() {
            let code = status.as_u16();
            let preview: String = body.trim().chars().take(300).collect();
            if (400..500).contains(&code) && code != 408 && code != 429 {
                return Err(XbergError::validation(format!(
                    "GCP WIF impersonation rejected (HTTP {code}): {preview}"
                )));
            }
            return Err(XbergError::Other(format!(
                "GCP WIF impersonation transient HTTP {code}: {preview}"
            )));
        }

        let parsed: ImpersonationTokenResponse = serde_json::from_str(body.trim())
            .map_err(|e| XbergError::Other(format!("GCP WIF impersonation invalid JSON: {e}")))?;
        let expires_at = parsed
            .expire_time
            .as_deref()
            .and_then(|raw| raw.trim().parse::<Timestamp>().ok())
            .map(|ts| {
                let rem = ts.as_second().saturating_sub(Timestamp::now().as_second()).max(0);
                Instant::now() + Duration::from_secs(u64::try_from(rem).unwrap_or(0))
            })
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));

        Ok(CachedToken {
            access_token: parsed.access_token,
            quota_project_id: ext.quota_project_id,
            expires_at,
        })
    }

    async fn load_wif_subject_token(&self, source: &ExternalCredentialSource) -> Result<String> {
        let raw = if let Some(ref file_path) = source.file {
            tokio::fs::read_to_string(file_path).await.map_err(|e| {
                XbergError::validation(format!(
                    "failed to read GCP WIF subject token file '{file_path}': {e}"
                ))
            })?
        } else if let Some(ref url) = source.url {
            let mut req = self.client.get(url).timeout(Duration::from_secs(10));
            for (k, v) in &source.headers {
                req = req.header(k.as_str(), v.as_str());
            }
            let resp = req
                .send()
                .await
                .map_err(|e| XbergError::Other(format!("failed to fetch GCP WIF subject token from '{url}': {e}")))?;
            let status = resp.status();
            let text = resp
                .text()
                .await
                .map_err(|e| XbergError::Other(format!("failed to read GCP WIF subject token response: {e}")))?;
            if !status.is_success() {
                return Err(XbergError::Other(format!(
                    "GCP WIF subject token URL HTTP {}: {}",
                    status.as_u16(),
                    text.trim()
                )));
            }
            text
        } else {
            return Err(XbergError::validation(
                "GCP external_account WIF credential_source must specify 'file' or 'url'".to_string(),
            ));
        };

        let trimmed = raw.trim();
        if let Some(ref fmt) = source.format
            && fmt.format_type.eq_ignore_ascii_case("json")
        {
            let field = fmt.subject_token_field_name.as_deref().ok_or_else(|| {
                XbergError::validation(
                    "GCP WIF JSON credential_source.format requires subject_token_field_name".to_string(),
                )
            })?;
            let parsed: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
                XbergError::validation(format!("GCP WIF subject token is not valid JSON: {e}"))
            })?;
            let tok = parsed
                .get(field)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    XbergError::validation(format!(
                        "GCP WIF subject token JSON missing string field '{field}'"
                    ))
                })?;
            return Ok(tok.to_string());
        }

        if trimmed.is_empty() {
            return Err(XbergError::validation("GCP WIF subject token is empty".to_string()));
        }
        Ok(trimmed.to_string())
    }

    async fn post_oauth_form(
        &self,
        token_uri: &str,
        form_body: String,
        quota_project_id: Option<String>,
        label: &str,
    ) -> Result<CachedToken> {
        let resp = self
            .client
            .post(token_uri)
            .timeout(Duration::from_secs(15))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("GCP OAuth2 ({label}) token request failed: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("GCP OAuth2 ({label}) response read failed: {e}")))?;
        if !status.is_success() {
            let code = status.as_u16();
            let preview: String = body.trim().chars().take(300).collect();
            if (400..500).contains(&code) && code != 408 && code != 429 {
                return Err(XbergError::validation(format!(
                    "GCP OAuth2 ({label}) rejected token exchange (HTTP {code}): {preview}"
                )));
            }
            return Err(XbergError::Other(format!(
                "GCP OAuth2 ({label}) transient HTTP {code}: {preview}"
            )));
        }

        let parsed: OAuthTokenResponse = serde_json::from_str(body.trim())
            .map_err(|e| XbergError::Other(format!("GCP OAuth2 ({label}) invalid JSON response: {e}")))?;

        Ok(CachedToken {
            access_token: parsed.access_token,
            quota_project_id,
            expires_at: Instant::now() + Duration::from_secs(parsed.expires_in),
        })
    }

    async fn fetch_metadata_adc_token(&self, dotenv: &HashMap<String, String>) -> Result<CachedToken> {
        let base = env_var("GCP_METADATA_ENDPOINT", dotenv)
            .unwrap_or_else(|| "http://metadata.google.internal".to_string());
        let url = format!(
            "{}/computeMetadata/v1/instance/service-accounts/default/token",
            base.trim_end_matches('/')
        );

        let resp = self
            .client
            .get(&url)
            .header("Metadata-Flavor", "Google")
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("GCP metadata server ADC fetch failed: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("GCP metadata server ADC read failed: {e}")))?;
        if !status.is_success() {
            return Err(XbergError::Other(format!(
                "GCP metadata server ADC HTTP {}: {}",
                status.as_u16(),
                body.trim()
            )));
        }

        let parsed: OAuthTokenResponse = serde_json::from_str(body.trim())
            .map_err(|e| XbergError::Other(format!("GCP metadata server invalid JSON: {e}")))?;

        Ok(CachedToken {
            access_token: parsed.access_token,
            quota_project_id: None,
            expires_at: Instant::now() + Duration::from_secs(parsed.expires_in),
        })
    }
}

fn default_gcloud_adc_path(dotenv: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(cfg_dir) = env_var("CLOUDSDK_CONFIG", dotenv) {
        return Some(PathBuf::from(cfg_dir).join("application_default_credentials.json"));
    }
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".config").join("gcloud").join("application_default_credentials.json"))
}

/// Build the Document AI `:process` endpoint URL.
pub(crate) fn build_documentai_endpoint(
    location: &str,
    project_id: &str,
    processor_id: &str,
    processor_version: Option<&str>,
) -> String {
    let loc = location.trim();
    let proj = project_id.trim();
    let proc_id = processor_id.trim();
    match processor_version.map(str::trim).filter(|s| !s.is_empty()) {
        Some(ver) => format!(
            "https://{loc}-documentai.googleapis.com/v1/projects/{proj}/locations/{loc}/processors/{proc_id}/processorVersions/{ver}:process"
        ),
        None => format!(
            "https://{loc}-documentai.googleapis.com/v1/projects/{proj}/locations/{loc}/processors/{proc_id}:process"
        ),
    }
}

/// Decode a PKCS#8 PEM private key block (`-----BEGIN PRIVATE KEY-----`) to raw DER bytes.
fn decode_pkcs8_pem(pem: &str) -> Result<Vec<u8>> {
    let mut b64 = String::new();
    let mut in_body = false;
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("-----BEGIN") {
            in_body = true;
            continue;
        }
        if trimmed.starts_with("-----END") {
            break;
        }
        if in_body && !trimmed.is_empty() {
            b64.push_str(trimmed);
        }
    }
    if b64.is_empty() {
        return Err(XbergError::validation(
            "GCP service account private_key is missing PEM body".to_string(),
        ));
    }
    STANDARD.decode(&b64).map_err(|e| {
        XbergError::validation(format!(
            "failed to base64-decode GCP service account private_key PEM: {e}"
        ))
    })
}

/// Sign a Google OAuth2 RS256 Service Account JWT assertion using `ring`.
pub(crate) fn build_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
    now: Timestamp,
) -> Result<String> {
    let der = decode_pkcs8_pem(private_key_pem)?;
    let key_pair = RsaKeyPair::from_pkcs8(&der).map_err(|e| {
        XbergError::validation(format!(
            "invalid PKCS#8 RSA private_key in GCP service account JSON: {e}"
        ))
    })?;

    let iat = now.as_second();
    let exp = iat + 3600;

    let header_json = serde_json::json!({
        "alg": "RS256",
        "typ": "JWT",
    });
    let claims_json = serde_json::json!({
        "iss": client_email,
        "sub": client_email,
        "scope": GOOGLE_CLOUD_PLATFORM_SCOPE,
        "aud": token_uri,
        "iat": iat,
        "exp": exp,
    });

    let header_b64 = URL_SAFE_NO_PAD.encode(header_json.to_string().as_bytes());
    let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");

    let rng = SystemRandom::new();
    let mut signature = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut signature)
        .map_err(|_| XbergError::Other("failed to RS256-sign GCP service account JWT".to_string()))?;

    let sig_b64 = URL_SAFE_NO_PAD.encode(&signature);
    Ok(format!("{signing_input}.{sig_b64}"))
}

fn sniff_mime(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        "image/tiff"
    } else if bytes.starts_with(b"BM") {
        "image/bmp"
    } else if bytes.starts_with(b"%PDF-") {
        "application/pdf"
    } else {
        "image/png"
    }
}

/// Extract anchored text using UTF-8 scalar char indices (matching Document AI's `textSegments`).
fn extract_anchor_text(full_text: &str, layout: Option<&DocumentAiLayout>) -> String {
    let Some(anchor) = layout.and_then(|l| l.text_anchor.as_ref()) else {
        return String::new();
    };
    let chars: Vec<char> = full_text.chars().collect();
    let mut out = String::new();
    for seg in &anchor.text_segments {
        let start = seg.start_index.as_ref().map_or(0, StringOrU64::as_usize);
        let end = seg.end_index.as_ref().map_or(0, StringOrU64::as_usize);
        if start < end && end <= chars.len() {
            for &ch in &chars[start..end] {
                out.push(ch);
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_documentai_tables(doc: &DocumentAiDocument) -> Vec<Table> {
    let mut extracted = Vec::new();
    for (page_idx, page) in doc.pages.iter().enumerate() {
        let page_number = u32::try_from(page_idx + 1).unwrap_or(u32::MAX);
        for table in &page.tables {
            let mut rows: Vec<Vec<String>> = Vec::new();
            for row in table.header_rows.iter().chain(table.body_rows.iter()) {
                let cells: Vec<String> = row
                    .cells
                    .iter()
                    .map(|cell| extract_anchor_text(&doc.text, cell.layout.as_ref()))
                    .collect();
                if !cells.is_empty() {
                    rows.push(cells);
                }
            }
            if rows.is_empty() {
                continue;
            }
            let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
            if cols == 0 {
                continue;
            }
            for row in &mut rows {
                row.resize(cols, String::new());
            }
            let mut md = String::new();
            for (idx, row) in rows.iter().enumerate() {
                let escaped: Vec<String> = row.iter().map(|c| c.replace('|', "\\|")).collect();
                md.push_str("| ");
                md.push_str(&escaped.join(" | "));
                md.push_str(" |\n");
                if idx == 0 {
                    md.push_str("| ");
                    md.push_str(&vec!["---"; cols].join(" | "));
                    md.push_str(" |\n");
                }
            }
            let columns = rows.first().cloned();
            extracted.push(Table {
                cells: rows,
                markdown: md.trim_end().to_string(),
                page_number,
                bounding_box: None,
                table_id: None,
                cell_styles: Vec::new(),
                columns,
            });
        }
    }
    extracted
}

impl Plugin for GcpDocumentAiOcrBackend {
    fn name(&self) -> &str {
        GCP_DOCUMENTAI_BACKEND_NAME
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
impl OcrBackend for GcpDocumentAiOcrBackend {
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        if image_bytes.is_empty() {
            return Err(XbergError::validation(
                "gcp-documentai received empty image bytes".to_string(),
            ));
        }

        let opts: GcpDocumentAiOptions = match config.backend_options.as_ref() {
            Some(val) => serde_json::from_value(val.clone())
                .map_err(|e| XbergError::validation(format!("invalid gcp-documentai backend_options: {e}")))?,
            None => GcpDocumentAiOptions::default(),
        };

        let dotenv = load_dotenv_map();

        let endpoint = if let Some(url) = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| self.default_endpoint_url.clone())
            .or_else(|| env_var("GCP_DOCUMENTAI_ENDPOINT", &dotenv))
        {
            url
        } else {
            let project_id = opts
                .project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| env_var("GCP_DOCUMENTAI_PROJECT_ID", &dotenv))
                .or_else(|| env_var("GOOGLE_CLOUD_PROJECT", &dotenv))
                .ok_or_else(|| {
                    XbergError::validation(
                        "gcp-documentai requires project_id (GCP_DOCUMENTAI_PROJECT_ID / GOOGLE_CLOUD_PROJECT or ocr.backend_options.project_id)"
                            .to_string(),
                    )
                })?;

            let processor_id = opts
                .processor_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| env_var("GCP_DOCUMENTAI_PROCESSOR_ID", &dotenv))
                .ok_or_else(|| {
                    XbergError::validation(
                        "gcp-documentai requires processor_id (GCP_DOCUMENTAI_PROCESSOR_ID or ocr.backend_options.processor_id)"
                            .to_string(),
                    )
                })?;

            let location = opts
                .location
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| env_var("GCP_DOCUMENTAI_LOCATION", &dotenv))
                .unwrap_or_else(|| DEFAULT_GCP_LOCATION.to_string());

            let processor_version = opts
                .processor_version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| env_var("GCP_DOCUMENTAI_PROCESSOR_VERSION", &dotenv));

            build_documentai_endpoint(&location, &project_id, &processor_id, processor_version.as_deref())
        };

        let (bearer_token, cred_quota_project) = self.resolve_bearer_token(&opts, &dotenv).await?;
        let quota_project = opts
            .quota_project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| env_var("GCP_DOCUMENTAI_QUOTA_PROJECT", &dotenv))
            .or(cred_quota_project);
        let mime_type = sniff_mime(image_bytes);

        let payload = serde_json::json!({
            "rawDocument": {
                "content": STANDARD.encode(image_bytes),
                "mimeType": mime_type,
            },
            "skipHumanReview": opts.skip_human_review.unwrap_or(true),
            "imagelessMode": opts.imageless_mode.unwrap_or(false),
        });

        let timeout = Duration::from_secs(opts.timeout_secs.unwrap_or(DEFAULT_DOCUMENTAI_TIMEOUT_SECS).max(5));
        let body_bytes = serde_json::to_vec(&payload)
            .map_err(|e| XbergError::Other(format!("gcp-documentai request encode failed: {e}")))?;

        let mut req = self
            .client
            .post(&endpoint)
            .bearer_auth(&bearer_token)
            .header("content-type", "application/json")
            .timeout(timeout);
        if let Some(ref qp) = quota_project {
            req = req.header("x-goog-user-project", qp);
        }

        let response = req
            .body(body_bytes)
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("gcp-documentai network/timeout error: {e}")))?;

        let status = response.status();
        let resp_text = response
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("gcp-documentai response read failed: {e}")))?;

        if !status.is_success() {
            let code = status.as_u16();
            let preview: String = resp_text.trim().chars().take(400).collect();
            if (400..500).contains(&code) && code != 408 && code != 429 {
                return Err(XbergError::validation(format!(
                    "gcp-documentai rejected request with HTTP {code}: {preview}"
                )));
            }
            return Err(XbergError::Other(format!(
                "gcp-documentai transient HTTP {code}: {preview}"
            )));
        }

        let parsed: ProcessDocumentResponse = serde_json::from_str(resp_text.trim())
            .map_err(|e| XbergError::Other(format!("gcp-documentai invalid JSON response: {e}")))?;

        let Some(doc_ai) = parsed.document else {
            return Err(XbergError::Other(
                "gcp-documentai response missing 'document' object".to_string(),
            ));
        };

        let mut content = doc_ai.text.trim().to_string();
        let tables = extract_documentai_tables(&doc_ai);
        if !tables.is_empty() {
            if !content.is_empty() {
                content.push_str("\n\n");
            }
            let md_tables: Vec<&str> = tables.iter().map(|t| t.markdown.as_str()).collect();
            content.push_str(&md_tables.join("\n\n"));
        }

        let mut doc = ExtractedDocument::default();
        doc.content = content;
        doc.tables = tables;
        doc.mime_type = Cow::Borrowed("text/plain");
        doc.metadata.additional.insert(
            Cow::Borrowed("gcp_documentai_page_count"),
            serde_json::json!(doc_ai.pages.len()),
        );
        if let Some(m) = doc_ai.mime_type {
            doc.metadata
                .additional
                .insert(Cow::Borrowed("gcp_documentai_mime_type"), serde_json::json!(m));
        }
        if !doc_ai.entities.is_empty()
            && let Ok(entities_json) = serde_json::to_value(&doc_ai.entities)
        {
            doc.metadata
                .additional
                .insert(Cow::Borrowed("gcp_documentai_entities"), entities_json);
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

/// Register the built-in `"gcp-documentai"` OCR backend with Xberg's global OCR registry.
pub fn register_gcp_documentai_ocr_backend() -> Result<()> {
    register_ocr_backend(Arc::new(GcpDocumentAiOcrBackend::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_http(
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
        (format!("http://{addr}/v1/projects/p/locations/us/processors/proc:process"), handle)
    }

    #[test]
    fn builds_regional_and_versioned_documentai_endpoints() {
        assert_eq!(
            build_documentai_endpoint("us", "proj-1", "abc123", None),
            "https://us-documentai.googleapis.com/v1/projects/proj-1/locations/us/processors/abc123:process"
        );
        assert_eq!(
            build_documentai_endpoint("eu", "proj-1", "abc123", Some("pretrained-ocr-v2.0")),
            "https://eu-documentai.googleapis.com/v1/projects/proj-1/locations/eu/processors/abc123/processorVersions/pretrained-ocr-v2.0:process"
        );
    }

    #[tokio::test]
    async fn processes_document_extracting_text_tables_and_entities() {
        let full_text = "Receipt\nItem Price\nCoffee $5\n";
        let body = serde_json::json!({
            "document": {
                "mimeType": "image/png",
                "text": full_text,
                "pages": [{
                    "tables": [{
                        "headerRows": [{
                            "cells": [
                                { "layout": { "textAnchor": { "textSegments": [{ "startIndex": "8", "endIndex": "12" }] } } },
                                { "layout": { "textAnchor": { "textSegments": [{ "startIndex": "13", "endIndex": "18" }] } } }
                            ]
                        }],
                        "bodyRows": [{
                            "cells": [
                                { "layout": { "textAnchor": { "textSegments": [{ "startIndex": "19", "endIndex": "25" }] } } },
                                { "layout": { "textAnchor": { "textSegments": [{ "startIndex": "26", "endIndex": "28" }] } } }
                            ]
                        }]
                    }]
                }],
                "entities": [
                    { "type": "total_amount", "mentionText": "$5", "confidence": 0.99 }
                ]
            }
        })
        .to_string();

        let (endpoint, req_task) = spawn_mock_http("200 OK", body).await;
        let backend = GcpDocumentAiOcrBackend::with_defaults(endpoint, "ya29.test-token");
        let doc = backend
            .process_image(b"\x89PNG\r\n\x1a\nimg", &OcrConfig::default())
            .await
            .unwrap();
        let raw_req = req_task.await.unwrap();

        assert!(raw_req.to_ascii_lowercase().contains("authorization: bearer ya29.test-token"));
        assert!(raw_req.contains("\"mimeType\":\"image/png\""));
        assert!(doc.content.contains("Receipt"));
        assert!(doc.content.contains("| Item | Price |"));
        assert!(doc.content.contains("| Coffee | $5 |"));
        assert_eq!(
            doc.metadata.additional.get("gcp_documentai_page_count"),
            Some(&serde_json::json!(1))
        );
        assert!(doc.metadata.additional.contains_key("gcp_documentai_entities"));
    }

    #[tokio::test]
    async fn maps_http_403_to_validation_and_503_to_retryable() {
        let (ep_403, _) = spawn_mock_http("403 Forbidden", r#"{"error":{"message":"permission denied"}}"#.to_string()).await;
        let b_403 = GcpDocumentAiOcrBackend::with_defaults(ep_403, "ya29.bad");
        let err_403 = b_403
            .process_image(b"\x89PNG\r\n\x1a\nimg", &OcrConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err_403, XbergError::Validation { .. }));

        let (ep_503, _) = spawn_mock_http("503 Service Unavailable", r#"{"error":{"message":"unavailable"}}"#.to_string()).await;
        let b_503 = GcpDocumentAiOcrBackend::with_defaults(ep_503, "ya29.ok");
        let err_503 = b_503
            .process_image(b"\x89PNG\r\n\x1a\nimg", &OcrConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err_503, XbergError::Other(_)));
    }

    #[tokio::test]
    async fn fetches_adc_token_from_mock_metadata_server() {
        let (meta_url, req_task) = spawn_mock_http(
            "200 OK",
            r#"{"access_token":"ya29.adc-token","expires_in":3599}"#.to_string(),
        )
        .await;
        let base = meta_url.split("/v1/").next().unwrap().to_string();
        let mut dotenv = HashMap::new();
        dotenv.insert("GCP_METADATA_ENDPOINT".to_string(), base);

        let backend = GcpDocumentAiOcrBackend::new();
        let cached = backend.fetch_metadata_adc_token(&dotenv).await.unwrap();
        let raw_req = req_task.await.unwrap();

        assert_eq!(cached.access_token, "ya29.adc-token");
        assert!(cached.is_fresh());
        assert!(raw_req.to_ascii_lowercase().contains("metadata-flavor: google"));
        assert!(raw_req.contains("/computeMetadata/v1/instance/service-accounts/default/token"));
    }

    #[tokio::test]
    async fn exchanges_authorized_user_adc_and_sends_quota_project_header() {
        let (oauth_url, oauth_task) = spawn_mock_http(
            "200 OK",
            r#"{"access_token":"ya29.user-token","expires_in":3600}"#.to_string(),
        )
        .await;
        let (docai_url, docai_task) = spawn_mock_http(
            "200 OK",
            r#"{"document":{"text":"ADC hello","pages":[]}}"#.to_string(),
        )
        .await;

        let dir = tempfile::tempdir().unwrap();
        let adc_file = dir.path().join("application_default_credentials.json");
        std::fs::write(
            &adc_file,
            serde_json::json!({
                "type": "authorized_user",
                "client_id": "cid-123",
                "client_secret": "csec-456",
                "refresh_token": "1//refresh-789",
                "token_uri": oauth_url,
                "quota_project_id": "my-quota-proj"
            })
            .to_string(),
        )
        .unwrap();

        let backend = GcpDocumentAiOcrBackend::new();
        let mut cfg = OcrConfig::default();
        cfg.backend_options = Some(serde_json::json!({
            "endpoint_url": docai_url,
            "credentials_path": adc_file.to_string_lossy()
        }));

        let doc = backend
            .process_image(b"\x89PNG\r\n\x1a\nimg", &cfg)
            .await
            .unwrap();
        let oauth_req = oauth_task.await.unwrap();
        let docai_req = docai_task.await.unwrap();

        assert!(oauth_req.contains("grant_type=refresh_token"));
        assert!(oauth_req.contains("client_id=cid-123"));
        assert!(docai_req.to_ascii_lowercase().contains("authorization: bearer ya29.user-token"));
        assert!(docai_req.to_ascii_lowercase().contains("x-goog-user-project: my-quota-proj"));
        assert_eq!(doc.content, "ADC hello");
    }

    #[tokio::test]
    async fn exchanges_external_account_wif_with_impersonation() {
        let (sts_url, sts_task) = spawn_mock_http(
            "200 OK",
            r#"{"access_token":"sts-federated-tok","expires_in":3600}"#.to_string(),
        )
        .await;
        let (imp_url, imp_task) = spawn_mock_http(
            "200 OK",
            r#"{"accessToken":"ya29.wif-impersonated","expireTime":"2099-01-01T00:00:00Z"}"#.to_string(),
        )
        .await;

        let dir = tempfile::tempdir().unwrap();
        let ksa_token_file = dir.path().join("ksa-token");
        std::fs::write(&ksa_token_file, r#"{"id_token":"eyJ.oidc.jwt"}"#).unwrap();

        let wif_file = dir.path().join("wif-config.json");
        std::fs::write(
            &wif_file,
            serde_json::json!({
                "type": "external_account",
                "audience": "//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/k8s",
                "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
                "token_url": sts_url,
                "service_account_impersonation_url": imp_url,
                "quota_project_id": "wif-proj",
                "credential_source": {
                    "file": ksa_token_file.to_string_lossy(),
                    "format": {
                        "type": "json",
                        "subject_token_field_name": "id_token"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let backend = GcpDocumentAiOcrBackend::new();
        let cached = backend.exchange_credentials_file(&wif_file).await.unwrap();
        let sts_req = sts_task.await.unwrap();
        let imp_req = imp_task.await.unwrap();

        assert!(sts_req.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange"));
        assert!(sts_req.contains("subject_token=eyJ.oidc.jwt"));
        assert!(imp_req.to_ascii_lowercase().contains("authorization: bearer sts-federated-tok"));
        assert_eq!(cached.access_token, "ya29.wif-impersonated");
        assert_eq!(cached.quota_project_id.as_deref(), Some("wif-proj"));
        assert!(cached.is_fresh());
    }
}

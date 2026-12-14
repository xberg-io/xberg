//! AWS Textract OCR backend (`DetectDocumentText` and `AnalyzeDocument`).
//!
//! Registered under the backend name `"aws-textract"`. Signs requests with AWS
//! Signature Version 4 (`HMAC-SHA256` via `ring`) and supports both static
//! environment credentials and cloud workload identity:
//!
//! 1. Per-request `ocr.backend_options` (`access_key_id`, `secret_access_key`, optional `session_token`)
//! 2. Environment / `.env`: `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, optional `AWS_SESSION_TOKEN`
//! 3. AWS EKS IRSA / Web Identity: `AWS_WEB_IDENTITY_TOKEN_FILE` + `AWS_ROLE_ARN` via STS `AssumeRoleWithWebIdentity`
//! 4. AWS ECS Container Credentials: `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or `AWS_CONTAINER_CREDENTIALS_FULL_URI`
//! 5. AWS EC2 IMDSv2 metadata service (`http://169.254.169.254`, overridable via `AWS_EC2_METADATA_SERVICE_ENDPOINT`)
//!
//! ## Configuration (`ocr.backend_options`)
//!
//! ```json
//! {
//!   "region": "us-east-1",
//!   "operation": "analyze_document",
//!   "feature_types": ["TABLES", "FORMS"],
//!   "endpoint_url": "https://textract.us-east-1.amazonaws.com",
//!   "timeout_secs": 120
//! }
//! ```

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use jiff::Timestamp;
use ring::digest::{SHA256, digest};
use ring::hmac;
use serde::Deserialize;
use tokio::sync::RwLock;
use url::Url;
use xberg::core::config::OcrConfig;
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend};
use xberg::types::{ExtractedDocument, Table};
use xberg::{Result, XbergError};

use crate::config::{env_var, load_dotenv_map};

/// Registered name of the AWS Textract OCR backend.
pub const AWS_TEXTRACT_BACKEND_NAME: &str = "aws-textract";

/// Default AWS region when no region is configured.
pub const DEFAULT_AWS_REGION: &str = "us-east-1";

/// Default Textract operation.
pub const DEFAULT_TEXTRACT_OPERATION: &str = "detect_document_text";

/// Default HTTP request timeout in seconds for AWS Textract API calls.
pub const DEFAULT_TEXTRACT_TIMEOUT_SECS: u64 = 120;

const VALID_OPERATIONS: &[&str] = &["detect_document_text", "analyze_document"];
const VALID_FEATURE_TYPES: &[&str] = &["TABLES", "FORMS", "QUERIES", "SIGNATURES", "LAYOUT"];

/// Runtime options parsed from `OcrConfig::backend_options`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AwsTextractOptions {
    /// AWS region override (fallback: `AWS_TEXTRACT_REGION` -> `AWS_REGION` -> `AWS_DEFAULT_REGION` -> `~/.aws/config` -> `us-east-1`).
    pub region: Option<String>,
    /// Optional AWS shared profile name (fallback: `AWS_PROFILE` -> `AWS_DEFAULT_PROFILE` -> `"default"`).
    pub profile: Option<String>,
    /// Operation: `"detect_document_text"` (default) or `"analyze_document"`.
    pub operation: Option<String>,
    /// Feature types for `analyze_document` (default: `["TABLES", "FORMS"]`).
    pub feature_types: Option<Vec<String>>,
    /// Optional endpoint URL override (for VPC endpoints, LocalStack, or tests).
    pub endpoint_url: Option<String>,
    /// Optional explicit AWS access key ID override.
    pub access_key_id: Option<String>,
    /// Optional explicit AWS secret access key override.
    pub secret_access_key: Option<String>,
    /// Optional explicit AWS session token override.
    pub session_token: Option<String>,
    /// Optional HTTP request timeout in seconds (default: 120).
    pub timeout_secs: Option<u64>,
}

#[derive(Clone)]
struct AwsCredentials {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    expires_at: Option<Instant>,
}

impl AwsCredentials {
    fn is_fresh(&self) -> bool {
        match self.expires_at {
            Some(exp) => Instant::now() + Duration::from_secs(60) < exp,
            None => true,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TextractResponse {
    #[serde(default)]
    blocks: Vec<TextractBlock>,
    #[serde(default)]
    document_metadata: Option<TextractDocumentMetadata>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TextractDocumentMetadata {
    #[serde(default)]
    pages: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TextractBlock {
    #[serde(default)]
    id: String,
    #[serde(default)]
    block_type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    confidence: Option<f64>,
    #[serde(default)]
    row_index: Option<usize>,
    #[serde(default)]
    column_index: Option<usize>,
    #[serde(default)]
    entity_types: Vec<String>,
    #[serde(default)]
    relationships: Vec<TextractRelationship>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TextractRelationship {
    #[serde(rename = "Type", default)]
    rel_type: String,
    #[serde(default)]
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MetadataCredentialsJson {
    access_key_id: String,
    secret_access_key: String,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    expiration: Option<String>,
}

/// AWS Textract (`DetectDocumentText` / `AnalyzeDocument`) OCR backend.
pub struct AwsTextractOcrBackend {
    client: reqwest::Client,
    default_endpoint_url: Option<String>,
    default_region: Option<String>,
    default_creds: Option<AwsCredentials>,
    cached_creds: RwLock<Option<AwsCredentials>>,
}

impl std::fmt::Debug for AwsTextractOcrBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsTextractOcrBackend")
            .field("default_endpoint_url", &self.default_endpoint_url)
            .field("default_region", &self.default_region)
            .field("has_default_creds", &self.default_creds.is_some())
            .finish()
    }
}

impl Default for AwsTextractOcrBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AwsTextractOcrBackend {
    /// Create a backend that resolves region, endpoint, and credentials dynamically
    /// from `backend_options`, environment/`.env`, STS IRSA, ECS, or EC2 IMDSv2.
    #[must_use]
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            default_endpoint_url: None,
            default_region: None,
            default_creds: None,
            cached_creds: RwLock::new(None),
        }
    }

    /// Create a backend with explicit defaults (useful for tests or custom workers).
    #[must_use]
    pub fn with_defaults(
        endpoint_url: impl Into<String>,
        region: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        session_token: Option<String>,
    ) -> Self {
        let mut backend = Self::new();
        backend.default_endpoint_url = Some(endpoint_url.into());
        backend.default_region = Some(region.into());
        backend.default_creds = Some(AwsCredentials {
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            session_token,
            expires_at: None,
        });
        backend
    }

    async fn resolve_credentials(
        &self,
        opts: &AwsTextractOptions,
        region: &str,
        dotenv: &HashMap<String, String>,
    ) -> Result<AwsCredentials> {
        // 1. Explicit per-request credentials
        if let (Some(ak), Some(sk)) = (
            opts.access_key_id.as_deref().filter(|s| !s.trim().is_empty()),
            opts.secret_access_key.as_deref().filter(|s| !s.trim().is_empty()),
        ) {
            return Ok(AwsCredentials {
                access_key_id: ak.trim().to_string(),
                secret_access_key: sk.trim().to_string(),
                session_token: opts
                    .session_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                expires_at: None,
            });
        }

        // 2. Explicit builder defaults
        if let Some(ref creds) = self.default_creds {
            return Ok(creds.clone());
        }

        // 3. Environment / .env static credentials
        if let (Some(ak), Some(sk)) = (
            env_var("AWS_ACCESS_KEY_ID", dotenv),
            env_var("AWS_SECRET_ACCESS_KEY", dotenv),
        ) {
            return Ok(AwsCredentials {
                access_key_id: ak,
                secret_access_key: sk,
                session_token: env_var("AWS_SESSION_TOKEN", dotenv),
                expires_at: None,
            });
        }

        // 4. AWS shared credentials / config files (~/.aws/credentials, ~/.aws/config)
        let profile = resolve_aws_profile_name(opts, dotenv);
        let profile_cfg = load_aws_profile_settings(&profile, dotenv);
        if let (Some(ak), Some(sk)) = (
            profile_cfg.access_key_id.as_deref(),
            profile_cfg.secret_access_key.as_deref(),
        ) {
            return Ok(AwsCredentials {
                access_key_id: ak.to_string(),
                secret_access_key: sk.to_string(),
                session_token: profile_cfg.session_token,
                expires_at: None,
            });
        }

        // 5. Cached workload-identity credentials
        {
            let guard = self.cached_creds.read().await;
            if let Some(ref creds) = *guard
                && creds.is_fresh()
            {
                return Ok(creds.clone());
            }
        }

        // 6. EKS IRSA / STS AssumeRoleWithWebIdentity (from env or ~/.aws/config profile)
        let web_identity_token_file = env_var("AWS_WEB_IDENTITY_TOKEN_FILE", dotenv)
            .or(profile_cfg.web_identity_token_file);
        let role_arn = env_var("AWS_ROLE_ARN", dotenv).or(profile_cfg.role_arn);
        if let (Some(token_file), Some(role_arn)) = (web_identity_token_file, role_arn) {
            let creds = self
                .fetch_sts_web_identity_credentials(&token_file, &role_arn, region, dotenv)
                .await?;
            *self.cached_creds.write().await = Some(creds.clone());
            return Ok(creds);
        }

        // 6. ECS container metadata credentials
        if env_var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", dotenv).is_some()
            || env_var("AWS_CONTAINER_CREDENTIALS_FULL_URI", dotenv).is_some()
        {
            let creds = self.fetch_ecs_container_credentials(dotenv).await?;
            *self.cached_creds.write().await = Some(creds.clone());
            return Ok(creds);
        }

        // 7. EC2 IMDSv2 fallback
        match self.fetch_imds_credentials(dotenv).await {
            Ok(creds) => {
                *self.cached_creds.write().await = Some(creds.clone());
                Ok(creds)
            }
            Err(imds_err) => Err(XbergError::validation(format!(
                "aws-textract credentials not found: set AWS_ACCESS_KEY_ID/AWS_SECRET_ACCESS_KEY, EKS IRSA (AWS_WEB_IDENTITY_TOKEN_FILE + AWS_ROLE_ARN), ECS container credentials, or EC2 IMDSv2 ({imds_err})"
            ))),
        }
    }

    async fn fetch_sts_web_identity_credentials(
        &self,
        token_file: &str,
        role_arn: &str,
        region: &str,
        dotenv: &HashMap<String, String>,
    ) -> Result<AwsCredentials> {
        let web_identity_token = tokio::fs::read_to_string(token_file)
            .await
            .map_err(|e| XbergError::validation(format!("failed to read AWS_WEB_IDENTITY_TOKEN_FILE '{token_file}': {e}")))?;
        let web_identity_token = web_identity_token.trim();
        if web_identity_token.is_empty() {
            return Err(XbergError::validation(
                "AWS_WEB_IDENTITY_TOKEN_FILE is empty".to_string(),
            ));
        }

        let session_name = env_var("AWS_ROLE_SESSION_NAME", dotenv)
            .unwrap_or_else(|| "xberg-textract".to_string());
        let sts_endpoint = env_var("AWS_STS_ENDPOINT", dotenv)
            .unwrap_or_else(|| format!("https://sts.{region}.amazonaws.com/"));

        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("Action", "AssumeRoleWithWebIdentity")
            .append_pair("Version", "2011-06-15")
            .append_pair("RoleArn", role_arn)
            .append_pair("RoleSessionName", session_name.as_str())
            .append_pair("WebIdentityToken", web_identity_token)
            .finish();

        let resp = self
            .client
            .post(&sts_endpoint)
            .timeout(Duration::from_secs(15))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("AWS STS AssumeRoleWithWebIdentity request failed: {e}")))?;

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("AWS STS response read failed: {e}")))?;
        if !status.is_success() {
            let preview: String = body.trim().chars().take(300).collect();
            return Err(XbergError::Other(format!(
                "AWS STS AssumeRoleWithWebIdentity HTTP {}: {preview}",
                status.as_u16()
            )));
        }

        parse_sts_xml_credentials(&body)
    }

    async fn fetch_ecs_container_credentials(&self, dotenv: &HashMap<String, String>) -> Result<AwsCredentials> {
        let url = if let Some(rel) = env_var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", dotenv) {
            format!("http://169.254.170.2{rel}")
        } else if let Some(full) = env_var("AWS_CONTAINER_CREDENTIALS_FULL_URI", dotenv) {
            full
        } else {
            return Err(XbergError::validation(
                "ECS container credentials URI not set".to_string(),
            ));
        };

        let mut req = self.client.get(&url).timeout(Duration::from_secs(5));
        if let Some(auth) = env_var("AWS_CONTAINER_AUTHORIZATION_TOKEN", dotenv) {
            req = req.header("Authorization", auth);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("AWS ECS container credentials fetch failed: {e}")))?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("AWS ECS container credentials read failed: {e}")))?;
        if !status.is_success() {
            return Err(XbergError::Other(format!(
                "AWS ECS container credentials HTTP {}: {}",
                status.as_u16(),
                body.trim()
            )));
        }
        parse_metadata_json_credentials(&body)
    }

    async fn fetch_imds_credentials(&self, dotenv: &HashMap<String, String>) -> Result<AwsCredentials> {
        let base = env_var("AWS_EC2_METADATA_SERVICE_ENDPOINT", dotenv)
            .unwrap_or_else(|| "http://169.254.169.254".to_string());
        let base = base.trim_end_matches('/');

        let token = self
            .client
            .put(format!("{base}/latest/api/token"))
            .header("X-aws-ec2-metadata-token-ttl-seconds", "21600")
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("IMDSv2 token request failed: {e}")))?
            .error_for_status()
            .map_err(|e| XbergError::Other(format!("IMDSv2 token HTTP error: {e}")))?
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("IMDSv2 token read failed: {e}")))?;

        let role_list = self
            .client
            .get(format!("{base}/latest/meta-data/iam/security-credentials/"))
            .header("X-aws-ec2-metadata-token", token.trim())
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("IMDSv2 role lookup failed: {e}")))?
            .error_for_status()
            .map_err(|e| XbergError::Other(format!("IMDSv2 role HTTP error: {e}")))?
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("IMDSv2 role read failed: {e}")))?;

        let role = role_list
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .ok_or_else(|| XbergError::Other("IMDSv2 returned no IAM role".to_string()))?;

        let creds_body = self
            .client
            .get(format!("{base}/latest/meta-data/iam/security-credentials/{role}"))
            .header("X-aws-ec2-metadata-token", token.trim())
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("IMDSv2 credentials fetch failed: {e}")))?
            .error_for_status()
            .map_err(|e| XbergError::Other(format!("IMDSv2 credentials HTTP error: {e}")))?
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("IMDSv2 credentials read failed: {e}")))?;

        parse_metadata_json_credentials(&creds_body)
    }
}

/// Parsed settings from `~/.aws/credentials` and `~/.aws/config` for one profile.
#[derive(Debug, Default, Clone)]
struct AwsProfileSettings {
    access_key_id: Option<String>,
    secret_access_key: Option<String>,
    session_token: Option<String>,
    region: Option<String>,
    web_identity_token_file: Option<String>,
    role_arn: Option<String>,
}

fn resolve_aws_profile_name(opts: &AwsTextractOptions, dotenv: &HashMap<String, String>) -> String {
    opts.profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| env_var("AWS_PROFILE", dotenv))
        .or_else(|| env_var("AWS_DEFAULT_PROFILE", dotenv))
        .unwrap_or_else(|| "default".to_string())
}

fn parse_aws_ini_section(contents: &str, section_names: &[String]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut in_target = false;
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim();
            in_target = section_names.iter().any(|s| s == name);
            continue;
        }
        if in_target && let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                out.insert(key, val.to_string());
            }
        }
    }
    out
}

fn load_aws_profile_settings(profile: &str, dotenv: &HashMap<String, String>) -> AwsProfileSettings {
    let home = std::env::var("HOME").ok().map(PathBuf::from);
    let config_path = env_var("AWS_CONFIG_FILE", dotenv)
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".aws").join("config")));
    let creds_path = env_var("AWS_SHARED_CREDENTIALS_FILE", dotenv)
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".aws").join("credentials")));

    let config_sections = if profile == "default" {
        vec!["default".to_string(), "profile default".to_string()]
    } else {
        vec![format!("profile {profile}"), profile.to_string()]
    };
    let cred_sections = vec![profile.to_string()];

    let mut merged = HashMap::new();
    if let Some(path) = config_path
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        merged.extend(parse_aws_ini_section(&text, &config_sections));
    }
    // Credentials file takes precedence over config file for access keys.
    if let Some(path) = creds_path
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        merged.extend(parse_aws_ini_section(&text, &cred_sections));
    }

    AwsProfileSettings {
        access_key_id: merged.remove("aws_access_key_id"),
        secret_access_key: merged.remove("aws_secret_access_key"),
        session_token: merged.remove("aws_session_token"),
        region: merged.remove("region"),
        web_identity_token_file: merged.remove("web_identity_token_file"),
        role_arn: merged.remove("role_arn"),
    }
}

fn parse_expiry_instant(rfc3339: Option<&str>) -> Option<Instant> {
    let raw = rfc3339?.trim();
    let ts: Timestamp = raw.parse().ok()?;
    let now = Timestamp::now();
    let remaining_secs = ts.as_second().saturating_sub(now.as_second());
    Some(Instant::now() + Duration::from_secs(u64::try_from(remaining_secs.max(0)).unwrap_or(0)))
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

fn parse_sts_xml_credentials(xml: &str) -> Result<AwsCredentials> {
    let access_key_id = extract_xml_tag(xml, "AccessKeyId")
        .ok_or_else(|| XbergError::Other("AWS STS XML missing <AccessKeyId>".to_string()))?;
    let secret_access_key = extract_xml_tag(xml, "SecretAccessKey")
        .ok_or_else(|| XbergError::Other("AWS STS XML missing <SecretAccessKey>".to_string()))?;
    let session_token = extract_xml_tag(xml, "SessionToken");
    let expiration = extract_xml_tag(xml, "Expiration");
    Ok(AwsCredentials {
        access_key_id,
        secret_access_key,
        session_token,
        expires_at: parse_expiry_instant(expiration.as_deref()),
    })
}

fn parse_metadata_json_credentials(body: &str) -> Result<AwsCredentials> {
    let parsed: MetadataCredentialsJson = serde_json::from_str(body.trim())
        .map_err(|e| XbergError::Other(format!("failed to parse AWS metadata credentials JSON: {e}")))?;
    Ok(AwsCredentials {
        access_key_id: parsed.access_key_id,
        secret_access_key: parsed.secret_access_key,
        session_token: parsed.token,
        expires_at: parse_expiry_instant(parsed.expiration.as_deref()),
    })
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let signing_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&signing_key, data).as_ref().to_vec()
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(digest(&SHA256, bytes).as_ref())
}

struct SigV4Headers {
    amz_date: String,
    payload_hash: String,
    authorization: String,
}

fn sign_aws_v4_post(
    url: &Url,
    region: &str,
    service: &str,
    target: &str,
    content_type: &str,
    body: &[u8],
    creds: &AwsCredentials,
    now: Timestamp,
) -> Result<SigV4Headers> {
    let host = url
        .host_str()
        .ok_or_else(|| XbergError::validation(format!("AWS Textract endpoint '{url}' has no host")))?;
    let host_header = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let canonical_uri = if url.path().is_empty() { "/" } else { url.path() };
    let canonical_query = url.query().unwrap_or("");

    let amz_date = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.strftime("%Y%m%d").to_string();
    let payload_hash = sha256_hex(body);

    let mut headers: Vec<(&str, String)> = vec![
        ("content-type", content_type.to_string()),
        ("host", host_header),
        ("x-amz-content-sha256", payload_hash.clone()),
        ("x-amz-date", amz_date.clone()),
        ("x-amz-target", target.to_string()),
    ];
    if let Some(ref token) = creds.session_token {
        headers.push(("x-amz-security-token", token.clone()));
    }
    headers.sort_by(|a, b| a.0.cmp(b.0));

    let canonical_headers = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect::<String>();
    let signed_headers = headers
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(";");

    let canonical_request = format!(
        "POST\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(format!("AWS4{}", creds.secret_access_key).as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        creds.access_key_id
    );

    Ok(SigV4Headers {
        amz_date,
        payload_hash,
        authorization,
    })
}

fn collect_child_text(block: &TextractBlock, by_id: &HashMap<&str, &TextractBlock>) -> String {
    let mut parts = Vec::new();
    for rel in &block.relationships {
        if rel.rel_type == "CHILD" {
            for id in &rel.ids {
                if let Some(child) = by_id.get(id.as_str())
                    && let Some(ref txt) = child.text
                {
                    parts.push(txt.as_str());
                }
            }
        }
    }
    parts.join(" ")
}

fn extract_textract_tables(blocks: &[TextractBlock], by_id: &HashMap<&str, &TextractBlock>) -> Vec<Table> {
    let mut extracted = Vec::new();
    for block in blocks {
        if block.block_type != "TABLE" {
            continue;
        }
        let mut cells: Vec<(usize, usize, String)> = Vec::new();
        let mut max_row = 0usize;
        let mut max_col = 0usize;
        for rel in &block.relationships {
            if rel.rel_type == "CHILD" {
                for id in &rel.ids {
                    if let Some(cell) = by_id.get(id.as_str())
                        && cell.block_type == "CELL"
                    {
                        let r = cell.row_index.unwrap_or(1);
                        let c = cell.column_index.unwrap_or(1);
                        max_row = max_row.max(r);
                        max_col = max_col.max(c);
                        let cell_text = collect_child_text(cell, by_id);
                        cells.push((r, c, cell_text));
                    }
                }
            }
        }
        if max_row == 0 || max_col == 0 {
            continue;
        }
        let mut grid = vec![vec![String::new(); max_col]; max_row];
        for (r, c, text) in cells {
            if r >= 1 && c >= 1 {
                grid[r - 1][c - 1] = text;
            }
        }
        let mut md = String::new();
        for (idx, row) in grid.iter().enumerate() {
            let escaped: Vec<String> = row.iter().map(|c| c.replace('|', "\\|")).collect();
            md.push_str("| ");
            md.push_str(&escaped.join(" | "));
            md.push_str(" |\n");
            if idx == 0 {
                md.push_str("| ");
                md.push_str(&vec!["---"; max_col].join(" | "));
                md.push_str(" |\n");
            }
        }
        let columns = grid.first().cloned();
        extracted.push(Table {
            cells: grid,
            markdown: md.trim_end().to_string(),
            page_number: 1,
            bounding_box: None,
            table_id: None,
            cell_styles: Vec::new(),
            columns,
        });
    }
    extracted
}

fn extract_textract_forms(
    blocks: &[TextractBlock],
    by_id: &HashMap<&str, &TextractBlock>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut forms = serde_json::Map::new();
    for block in blocks {
        if block.block_type != "KEY_VALUE_SET" || !block.entity_types.iter().any(|t| t == "KEY") {
            continue;
        }
        let key = collect_child_text(block, by_id);
        if key.is_empty() {
            continue;
        }
        let mut val_parts = Vec::new();
        for rel in &block.relationships {
            if rel.rel_type == "VALUE" {
                for val_id in &rel.ids {
                    if let Some(val_block) = by_id.get(val_id.as_str()) {
                        let text = collect_child_text(val_block, by_id);
                        if !text.is_empty() {
                            val_parts.push(text);
                        }
                    }
                }
            }
        }
        forms.insert(key, serde_json::json!(val_parts.join(" ")));
    }
    forms
}

impl Plugin for AwsTextractOcrBackend {
    fn name(&self) -> &str {
        AWS_TEXTRACT_BACKEND_NAME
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
impl OcrBackend for AwsTextractOcrBackend {
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        if image_bytes.is_empty() {
            return Err(XbergError::validation(
                "aws-textract received empty image bytes".to_string(),
            ));
        }

        let opts: AwsTextractOptions = match config.backend_options.as_ref() {
            Some(val) => serde_json::from_value(val.clone())
                .map_err(|e| XbergError::validation(format!("invalid aws-textract backend_options: {e}")))?,
            None => AwsTextractOptions::default(),
        };

        let operation = opts
            .operation
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_TEXTRACT_OPERATION)
            .to_ascii_lowercase();
        if !VALID_OPERATIONS.contains(&operation.as_str()) {
            return Err(XbergError::validation(format!(
                "invalid aws-textract backend_options.operation '{operation}': expected one of {}",
                VALID_OPERATIONS.join(", ")
            )));
        }

        let feature_types = if operation == "analyze_document" {
            let list = opts
                .feature_types
                .clone()
                .unwrap_or_else(|| vec!["TABLES".to_string(), "FORMS".to_string()]);
            if list.is_empty() {
                return Err(XbergError::validation(
                    "aws-textract analyze_document requires at least one entry in feature_types".to_string(),
                ));
            }
            let mut normalized = Vec::with_capacity(list.len());
            for ft in list {
                let upper = ft.trim().to_ascii_uppercase();
                if !VALID_FEATURE_TYPES.contains(&upper.as_str()) {
                    return Err(XbergError::validation(format!(
                        "invalid aws-textract feature_type '{ft}': expected one of {}",
                        VALID_FEATURE_TYPES.join(", ")
                    )));
                }
                normalized.push(upper);
            }
            Some(normalized)
        } else {
            None
        };

        let dotenv = load_dotenv_map();
        let profile = resolve_aws_profile_name(&opts, &dotenv);
        let profile_cfg = load_aws_profile_settings(&profile, &dotenv);
        let region = opts
            .region
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| self.default_region.clone())
            .or_else(|| env_var("AWS_TEXTRACT_REGION", &dotenv))
            .or_else(|| env_var("AWS_REGION", &dotenv))
            .or_else(|| env_var("AWS_DEFAULT_REGION", &dotenv))
            .or(profile_cfg.region)
            .unwrap_or_else(|| DEFAULT_AWS_REGION.to_string());

        let endpoint_str = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| self.default_endpoint_url.clone())
            .or_else(|| env_var("AWS_TEXTRACT_ENDPOINT", &dotenv))
            .unwrap_or_else(|| format!("https://textract.{region}.amazonaws.com/"));

        let endpoint = Url::parse(&endpoint_str)
            .map_err(|e| XbergError::validation(format!("invalid aws-textract endpoint_url '{endpoint_str}': {e}")))?;

        let creds = self.resolve_credentials(&opts, &region, &dotenv).await?;

        let (amz_target, payload_json) = match operation.as_str() {
            "analyze_document" => (
                "Textract.AnalyzeDocument",
                serde_json::json!({
                    "Document": {
                        "Bytes": base64::engine::general_purpose::STANDARD.encode(image_bytes),
                    },
                    "FeatureTypes": feature_types.unwrap_or_default(),
                }),
            ),
            _ => (
                "Textract.DetectDocumentText",
                serde_json::json!({
                    "Document": {
                        "Bytes": base64::engine::general_purpose::STANDARD.encode(image_bytes),
                    }
                }),
            ),
        };

        let body_bytes = serde_json::to_vec(&payload_json)
            .map_err(|e| XbergError::Other(format!("aws-textract request encode failed: {e}")))?;
        let content_type = "application/x-amz-json-1.1";

        let sig = sign_aws_v4_post(
            &endpoint,
            &region,
            "textract",
            amz_target,
            content_type,
            &body_bytes,
            &creds,
            Timestamp::now(),
        )?;

        let timeout = Duration::from_secs(opts.timeout_secs.unwrap_or(DEFAULT_TEXTRACT_TIMEOUT_SECS).max(5));
        let mut req = self
            .client
            .post(endpoint.as_str())
            .timeout(timeout)
            .header("content-type", content_type)
            .header("x-amz-target", amz_target)
            .header("x-amz-date", &sig.amz_date)
            .header("x-amz-content-sha256", &sig.payload_hash)
            .header("authorization", &sig.authorization);
        if let Some(ref token) = creds.session_token {
            req = req.header("x-amz-security-token", token);
        }

        let response = req
            .body(body_bytes)
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("aws-textract network/timeout error: {e}")))?;

        let status = response.status();
        let resp_text = response
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("aws-textract response read failed: {e}")))?;

        if !status.is_success() {
            let code = status.as_u16();
            let preview: String = resp_text.trim().chars().take(400).collect();
            let is_throttled = preview.contains("ThrottlingException")
                || preview.contains("ProvisionedThroughputExceededException")
                || preview.contains("LimitExceededException")
                || code == 408
                || code == 429;
            if (400..500).contains(&code) && !is_throttled {
                return Err(XbergError::validation(format!(
                    "aws-textract rejected request with HTTP {code}: {preview}"
                )));
            }
            return Err(XbergError::Other(format!(
                "aws-textract transient HTTP {code}: {preview}"
            )));
        }

        let parsed: TextractResponse = serde_json::from_str(resp_text.trim())
            .map_err(|e| XbergError::Other(format!("aws-textract invalid JSON response: {e}")))?;

        let by_id: HashMap<&str, &TextractBlock> = parsed
            .blocks
            .iter()
            .filter(|b| !b.id.is_empty())
            .map(|b| (b.id.as_str(), b))
            .collect();

        let mut lines = Vec::new();
        let mut conf_sum = 0.0f64;
        let mut conf_count = 0usize;
        for block in &parsed.blocks {
            if block.block_type == "LINE"
                && let Some(ref txt) = block.text
            {
                lines.push(txt.as_str());
                if let Some(c) = block.confidence {
                    conf_sum += c;
                    conf_count += 1;
                }
            }
        }

        let mut content = lines.join("\n");
        let tables = extract_textract_tables(&parsed.blocks, &by_id);
        if !tables.is_empty() {
            if !content.is_empty() {
                content.push_str("\n\n");
            }
            let md_tables: Vec<&str> = tables.iter().map(|t| t.markdown.as_str()).collect();
            content.push_str(&md_tables.join("\n\n"));
        }

        let forms = extract_textract_forms(&parsed.blocks, &by_id);

        let mut doc = ExtractedDocument::default();
        doc.content = content;
        doc.tables = tables;
        doc.mime_type = Cow::Borrowed("text/plain");
        doc.metadata.additional.insert(
            Cow::Borrowed("aws_textract_operation"),
            serde_json::json!(operation),
        );
        doc.metadata.additional.insert(
            Cow::Borrowed("aws_textract_region"),
            serde_json::json!(region),
        );
        doc.metadata.additional.insert(
            Cow::Borrowed("aws_textract_block_count"),
            serde_json::json!(parsed.blocks.len()),
        );
        if let Some(meta) = parsed.document_metadata {
            doc.metadata.additional.insert(
                Cow::Borrowed("aws_textract_pages"),
                serde_json::json!(meta.pages),
            );
        }
        if conf_count > 0 {
            doc.metadata.additional.insert(
                Cow::Borrowed("aws_textract_mean_confidence"),
                serde_json::json!(conf_sum / (conf_count as f64)),
            );
        }
        if !forms.is_empty() {
            doc.metadata.additional.insert(
                Cow::Borrowed("aws_textract_forms"),
                serde_json::Value::Object(forms),
            );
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

/// Register the built-in `"aws-textract"` OCR backend with Xberg's global OCR registry.
pub fn register_aws_textract_ocr_backend() -> Result<()> {
    register_ocr_backend(Arc::new(AwsTextractOcrBackend::new()))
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
                "HTTP/1.1 {status_line}\r\nContent-Type: application/x-amz-json-1.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        });
        (format!("http://{addr}/"), handle)
    }

    #[test]
    fn parses_sts_assume_role_xml() {
        let xml = r#"<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult><Credentials><AccessKeyId>ASIA123</AccessKeyId><SecretAccessKey>SECRET456</SecretAccessKey><SessionToken>TOK789</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResponse>"#;
        let creds = parse_sts_xml_credentials(xml).unwrap();
        assert_eq!(creds.access_key_id, "ASIA123");
        assert_eq!(creds.secret_access_key, "SECRET456");
        assert_eq!(creds.session_token.as_deref(), Some("TOK789"));
        assert!(creds.is_fresh());
    }

    #[tokio::test]
    async fn signs_and_extracts_detect_document_text() {
        let body = serde_json::json!({
            "DocumentMetadata": { "Pages": 1 },
            "Blocks": [
                { "Id": "1", "BlockType": "PAGE" },
                { "Id": "2", "BlockType": "LINE", "Text": "Invoice #42", "Confidence": 99.5 },
                { "Id": "3", "BlockType": "LINE", "Text": "Total: $120.00", "Confidence": 98.5 }
            ]
        })
        .to_string();
        let (endpoint, req_task) = spawn_mock_http("200 OK", body).await;

        let backend = AwsTextractOcrBackend::with_defaults(
            endpoint,
            "ap-southeast-1",
            "AKIAEXAMPLE",
            "SECRETEXAMPLE",
            Some("SESSIONTOK".to_string()),
        );
        let doc = backend
            .process_image(b"\x89PNG\r\n\x1a\nimg", &OcrConfig::default())
            .await
            .unwrap();
        let raw_req = req_task.await.unwrap();

        assert!(raw_req.to_ascii_lowercase().contains("x-amz-target: textract.detectdocumenttext"));
        assert!(raw_req.to_ascii_lowercase().contains("x-amz-security-token: sessiontok"));
        assert!(raw_req.contains("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/"));
        assert!(raw_req.contains("/ap-southeast-1/textract/aws4_request"));
        assert_eq!(doc.content, "Invoice #42\nTotal: $120.00");
        assert_eq!(
            doc.metadata.additional.get("aws_textract_pages"),
            Some(&serde_json::json!(1))
        );
    }

    #[tokio::test]
    async fn analyze_document_renders_tables_and_extracts_forms() {
        let body = serde_json::json!({
            "DocumentMetadata": { "Pages": 1 },
            "Blocks": [
                { "Id": "w1", "BlockType": "WORD", "Text": "Item" },
                { "Id": "w2", "BlockType": "WORD", "Text": "Price" },
                { "Id": "w3", "BlockType": "WORD", "Text": "Widget" },
                { "Id": "w4", "BlockType": "WORD", "Text": "$10" },
                { "Id": "c1", "BlockType": "CELL", "RowIndex": 1, "ColumnIndex": 1, "Relationships": [{"Type": "CHILD", "Ids": ["w1"]}] },
                { "Id": "c2", "BlockType": "CELL", "RowIndex": 1, "ColumnIndex": 2, "Relationships": [{"Type": "CHILD", "Ids": ["w2"]}] },
                { "Id": "c3", "BlockType": "CELL", "RowIndex": 2, "ColumnIndex": 1, "Relationships": [{"Type": "CHILD", "Ids": ["w3"]}] },
                { "Id": "c4", "BlockType": "CELL", "RowIndex": 2, "ColumnIndex": 2, "Relationships": [{"Type": "CHILD", "Ids": ["w4"]}] },
                { "Id": "t1", "BlockType": "TABLE", "Relationships": [{"Type": "CHILD", "Ids": ["c1", "c2", "c3", "c4"]}] },
                { "Id": "k1", "BlockType": "KEY_VALUE_SET", "EntityTypes": ["KEY"], "Relationships": [{"Type": "CHILD", "Ids": ["w1"]}, {"Type": "VALUE", "Ids": ["v1"]}] },
                { "Id": "v1", "BlockType": "KEY_VALUE_SET", "EntityTypes": ["VALUE"], "Relationships": [{"Type": "CHILD", "Ids": ["w3"]}] }
            ]
        })
        .to_string();
        let (endpoint, req_task) = spawn_mock_http("200 OK", body).await;

        let backend = AwsTextractOcrBackend::with_defaults(endpoint, "us-east-1", "AKIA", "SECRET", None);
        let mut cfg = OcrConfig::default();
        cfg.backend_options = Some(serde_json::json!({
            "operation": "analyze_document",
            "feature_types": ["TABLES", "FORMS"]
        }));
        let doc = backend.process_image(b"\x89PNG\r\n\x1a\nimg", &cfg).await.unwrap();
        let raw_req = req_task.await.unwrap();

        assert!(raw_req.to_ascii_lowercase().contains("x-amz-target: textract.analyzedocument"));
        assert!(doc.content.contains("| Item | Price |"));
        assert!(doc.content.contains("| Widget | $10 |"));
        assert_eq!(
            doc.metadata.additional.get("aws_textract_forms"),
            Some(&serde_json::json!({ "Item": "Widget" }))
        );
    }

    #[tokio::test]
    async fn classifies_access_denied_as_validation_and_throttling_as_retryable() {
        let (ep_denied, _) = spawn_mock_http(
            "400 Bad Request",
            r#"{"__type":"AccessDeniedException","Message":"not authorized"}"#.to_string(),
        )
        .await;
        let b_denied = AwsTextractOcrBackend::with_defaults(ep_denied, "us-east-1", "AKIA", "SECRET", None);
        let err_denied = b_denied
            .process_image(b"\x89PNG\r\n\x1a\nimg", &OcrConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err_denied, XbergError::Validation { .. }));

        let (ep_throttle, _) = spawn_mock_http(
            "400 Bad Request",
            r#"{"__type":"ProvisionedThroughputExceededException","Message":"slow down"}"#.to_string(),
        )
        .await;
        let b_throttle = AwsTextractOcrBackend::with_defaults(ep_throttle, "us-east-1", "AKIA", "SECRET", None);
        let err_throttle = b_throttle
            .process_image(b"\x89PNG\r\n\x1a\nimg", &OcrConfig::default())
            .await
            .unwrap_err();
        assert!(matches!(err_throttle, XbergError::Other(_)));
    }

    #[test]
    fn loads_shared_credentials_and_config_profile() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config");
        let creds_path = dir.path().join("credentials");

        std::fs::write(
            &config_path,
            "[default]\nregion = us-west-2\n\n[profile prod]\nregion = ap-southeast-1\nrole_arn = arn:aws:iam::123:role/doc\n",
        )
        .unwrap();
        std::fs::write(
            &creds_path,
            "[default]\naws_access_key_id = AKIADEFAULT\naws_secret_access_key = SECRETDEF\n\n[prod]\naws_access_key_id = AKIAPROD\naws_secret_access_key = SECRETPROD\naws_session_token = TOKPROD\n",
        )
        .unwrap();

        let mut dotenv = HashMap::new();
        dotenv.insert(
            "AWS_CONFIG_FILE".to_string(),
            config_path.to_string_lossy().into_owned(),
        );
        dotenv.insert(
            "AWS_SHARED_CREDENTIALS_FILE".to_string(),
            creds_path.to_string_lossy().into_owned(),
        );

        let default_cfg = load_aws_profile_settings("default", &dotenv);
        assert_eq!(default_cfg.access_key_id.as_deref(), Some("AKIADEFAULT"));
        assert_eq!(default_cfg.region.as_deref(), Some("us-west-2"));

        let prod_cfg = load_aws_profile_settings("prod", &dotenv);
        assert_eq!(prod_cfg.access_key_id.as_deref(), Some("AKIAPROD"));
        assert_eq!(prod_cfg.session_token.as_deref(), Some("TOKPROD"));
        assert_eq!(prod_cfg.region.as_deref(), Some("ap-southeast-1"));
        assert_eq!(prod_cfg.role_arn.as_deref(), Some("arn:aws:iam::123:role/doc"));
    }
}

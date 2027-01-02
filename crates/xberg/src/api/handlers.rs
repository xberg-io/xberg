//! API request handlers.

use axum::body::to_bytes;
use axum::extract::{FromRequest, Multipart, Request};
use axum::http::{HeaderMap, StatusCode, header};
use axum::{Json, extract::State, response::IntoResponse};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;

use crate::cache;
use crate::core::config::{ExtractInput, ExtractInputKind, ExtractionResult, FileExtractionConfig};
use crate::service::cache_admin::{self, WarmStatus};
use crate::service::remote::{self, RemotePolicy};

use std::sync::Arc;

use super::{
    error::{ApiError, JsonApi, MultipartApi},
    jobs::job_error,
    multipart::MaxFieldBytes,
    types::{
        ApiState, AsyncJobResponse, CacheClearResponse, CacheStatsResponse, DetectResponse, ErrorCode, ErrorResponse,
        HealthResponse, JobStatusResponse, ManifestEntryResponse, ManifestResponse, VersionResponse, WarmRequest,
        WarmResponse,
    },
};

/// Multipart field names accepted by `/v2/extract` and `/v2/extract-async`.
///
/// Validation is an allowlist: a field outside this set is rejected rather than
/// silently dropped, so a typo (`configuration`, `outputFormat`) fails loudly
/// instead of being ignored and quietly falling back to the server defaults (#248).
pub(crate) const ACCEPTED_EXTRACT_MULTIPART_FIELDS: [&str; 9] = [
    "file",
    "files",
    "urls",
    "inputs",
    "config",
    "output_format",
    "pdf_password",
    "format",
    "include_image_data",
];

/// Build the rejection for a multipart field name outside the allowlist.
fn unknown_multipart_field_error(field_name: &str) -> ApiError {
    ApiError::validation(crate::error::XbergError::validation(format!(
        "Unknown multipart field '{}'. Accepted fields: {}",
        field_name,
        ACCEPTED_EXTRACT_MULTIPART_FIELDS.join(", ")
    )))
}

/// Unified extraction input accepted by `/v2/extract` and `/v2/extract-async`.
#[derive(Debug, Clone)]
enum ApiExtractInput {
    Bytes {
        data: Bytes,
        mime_type: String,
        file_name: Option<String>,
        config: Option<serde_json::Value>,
        use_layout_for_markdown: Option<bool>,
        pdf_page_limit: Option<i64>,
    },
    Uri {
        uri: String,
        mime_type: Option<String>,
        config: Option<serde_json::Value>,
        use_layout_for_markdown: Option<bool>,
        pdf_page_limit: Option<i64>,
    },
}

impl ApiExtractInput {
    fn resolve_config(
        mut self,
        effective: &crate::ExtractionConfig,
        allow_caller_llm_env_credentials: bool,
    ) -> Result<ResolvedApiExtractInput, ApiError> {
        let config = match &mut self {
            Self::Bytes { config, .. } | Self::Uri { config, .. } => config.take(),
        };
        let config = resolve_input_config(config, effective, allow_caller_llm_env_credentials)?;
        Ok(ResolvedApiExtractInput { input: self, config })
    }
}

struct ResolvedApiExtractInput {
    input: ApiExtractInput,
    config: Option<FileExtractionConfig>,
}

impl ApiExtractInput {
    /// Bytes this input holds in memory while it is queued.
    #[cfg(feature = "api")]
    fn held_bytes(&self) -> usize {
        match self {
            Self::Bytes { data, .. } => data.len(),
            Self::Uri { uri, .. } => uri.len(),
        }
    }
}

impl ResolvedApiExtractInput {
    fn into_core_input(self) -> ExtractInput {
        let Self { input, config } = self;
        match input {
            ApiExtractInput::Bytes {
                data,
                mime_type,
                file_name,
                use_layout_for_markdown,
                pdf_page_limit,
                ..
            } => ExtractInput {
                config,
                use_layout_for_markdown,
                pdf_page_limit,
                ..ExtractInput::from_bytes(data, mime_type, file_name)
            },
            ApiExtractInput::Uri {
                uri,
                mime_type,
                use_layout_for_markdown,
                pdf_page_limit,
                ..
            } => ExtractInput {
                kind: ExtractInputKind::Uri,
                uri: Some(uri),
                mime_type,
                config,
                use_layout_for_markdown,
                pdf_page_limit,
                ..Default::default()
            },
        }
    }
}

#[derive(Debug)]
pub(crate) struct UnifiedExtractRequest {
    inputs: Vec<ApiExtractInput>,
    /// Caller config as sent, kept as JSON so it merges over the operator config field by field.
    config: Option<serde_json::Value>,
    output_format: Option<crate::core::config::OutputFormat>,
    pdf_passwords: Vec<String>,
    use_toon: bool,
    include_image_data: bool,
}

impl UnifiedExtractRequest {
    /// Merge the caller config over the operator config and apply the operator's policy.
    fn resolve_config(
        &mut self,
        operator: &crate::core::config::ExtractionConfig,
        allow_caller_llm_env_credentials: bool,
    ) -> Result<crate::core::config::ExtractionConfig, ApiError> {
        RemotePolicy::http(false, allow_caller_llm_env_credentials)
            .resolve_request(operator, self.config.take().as_ref())
            .map_err(ApiError::caller_config)
    }

    fn resolve_input_configs(
        inputs: Vec<ApiExtractInput>,
        effective: &crate::ExtractionConfig,
        allow_caller_llm_env_credentials: bool,
    ) -> Result<Vec<ResolvedApiExtractInput>, ApiError> {
        inputs
            .into_iter()
            .map(|input| input.resolve_config(effective, allow_caller_llm_env_credentials))
            .collect()
    }
}

fn hold_inputs_to_server_limits(inputs: &mut [ResolvedApiExtractInput], operator: &crate::ExtractionConfig) {
    for config in inputs.iter_mut().filter_map(|input| input.config.as_mut()) {
        remote::hold_input_to_server_limits(config, operator);
    }
}

fn resolve_input_config(
    config: Option<serde_json::Value>,
    effective: &crate::ExtractionConfig,
    allow_caller_llm_env_credentials: bool,
) -> Result<Option<FileExtractionConfig>, ApiError> {
    let Some(mut config) = config else {
        return Ok(None);
    };
    remote::prepare_input_override(effective, &mut config).map_err(ApiError::caller_config)?;
    let mut config: FileExtractionConfig = serde_json::from_value(config).map_err(|error| {
        ApiError::validation(crate::error::XbergError::validation(format!(
            "Invalid per-input configuration: {error}"
        )))
    })?;
    RemotePolicy::http(false, allow_caller_llm_env_credentials)
        .check_input_llm_stages(effective, &config)
        .map_err(ApiError::caller_config)?;
    remote::adopt_input_operator_policy(&mut config, effective);
    Ok(Some(config))
}

fn validate_caller_config_value(config: &serde_json::Value) -> Result<(), ApiError> {
    remote::validate_caller_config(config).map_err(ApiError::caller_config)
}

/// Reject a request config that does not deserialize, at parse time rather than at merge time.
fn check_request_config_shape(config: &serde_json::Value) -> Result<(), ApiError> {
    serde_json::from_value::<crate::core::config::ExtractionConfig>(config.clone())
        .map(drop)
        .map_err(|e| {
            ApiError::validation(crate::error::XbergError::validation(format!(
                "Invalid extraction configuration: {e}"
            )))
        })
}

fn validate_input_config_values(inputs: &serde_json::Value) -> Result<(), ApiError> {
    let values = match inputs {
        serde_json::Value::Array(values) => values.as_slice(),
        value => std::slice::from_ref(value),
    };
    for input in values {
        if let Some(config) = input.get("config") {
            validate_caller_config_value(config)?;
        }
    }
    Ok(())
}

/// The `application/json` body of the extract endpoints.
#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonUnifiedExtractRequest {
    /// The documents to extract.
    #[schema(min_items = 1)]
    inputs: Vec<JsonExtractInput>,
    /// Extraction settings merged over the server's.
    #[serde(default)]
    config: Option<serde_json::Value>,
    /// Response encoding: `json` (the default) or `toon`.
    #[serde(default)]
    format: Option<String>,
    /// Whether the response carries image bytes.
    #[serde(default = "default_include_image_data")]
    include_image_data: bool,
}

fn default_include_image_data() -> bool {
    true
}

/// One input of a JSON extract body: a URI, or an object describing the input.
// `Serialize` is derived so that `untagged` reaches the schema derive. ~keep
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
#[serde(untagged)]
pub(crate) enum JsonExtractInput {
    Uri(String),
    // Boxed: the object form is ~6 KB, so an unboxed variant made every `JsonExtractInput`
    // that size even for the bare-URI case. Private to this module, so this is not an API
    // change.
    Object(Box<JsonExtractInputObject>),
}

// Written out because an untagged derive hides which field of an object was refused. ~keep
impl<'de> serde::Deserialize<'de> for JsonExtractInput {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;

        match serde_json::Value::deserialize(deserializer)? {
            serde_json::Value::String(uri) => Ok(Self::Uri(uri)),
            value @ serde_json::Value::Object(_) => serde_json::from_value(value)
                .map(|object| Self::Object(Box::new(object)))
                .map_err(D::Error::custom),
            _ => Err(D::Error::custom("each input must be a string or an object")),
        }
    }
}

/// An input given as an object. One of `uri`, `url`, `path`, `data` or `text` is required.
#[derive(Debug, serde::Deserialize, serde::Serialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct JsonExtractInputObject {
    /// `uri`, `bytes`, `base64` or `text`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default, rename = "type")]
    input_type: Option<String>,
    #[serde(default)]
    uri: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    path: Option<String>,
    /// Base64-encoded bytes.
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    mime_type: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    /// Per-input extraction overrides, merged over the request-level config.
    ///
    /// Threaded into [`ExtractInput::config`], which the engine merges via
    /// `ExtractionConfig::with_file_overrides`. Without this the HTTP API could
    /// only ever apply one config to every input in a batch (#247).
    #[serde(default)]
    config: Option<serde_json::Value>,
    #[serde(default)]
    use_layout_for_markdown: Option<bool>,
    #[serde(default)]
    pdf_page_limit: Option<i64>,
}

/// The `multipart/form-data` body of the extract endpoints. The decoded fields must supply at
/// least one extraction input across `file`, `files`, `urls` and `inputs`.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub(crate) struct ExtractMultipartForm {
    /// A document to extract; the field may repeat.
    #[schema(value_type = Option<String>, format = Binary, nullable = false)]
    file: Option<Vec<u8>>,
    /// Documents to extract; the field may repeat.
    #[schema(value_type = Option<Vec<String>>, format = Binary, nullable = false, min_items = 1)]
    files: Option<Vec<u8>>,
    /// A JSON URL string or array of URL strings. An empty array contributes no inputs.
    #[schema(nullable = false)]
    urls: Option<String>,
    /// A JSON input or array using the entries of the JSON body's `inputs` field.
    /// An empty array contributes no inputs.
    #[schema(nullable = false)]
    inputs: Option<String>,
    /// JSON extraction settings merged over the server's.
    config: Option<String>,
    /// `plain`, `markdown`, `djot`, `html`, `json` or `doctags`.
    output_format: Option<String>,
    /// A PDF password; the field may repeat.
    pdf_password: Option<String>,
    /// Response encoding: `json` (the default) or `toon`.
    format: Option<String>,
    /// Whether the response carries image bytes.
    include_image_data: Option<bool>,
}

/// The `multipart/form-data` body of `/v2/detect`.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub(crate) struct DetectMultipartForm {
    /// The file to type; `files` is accepted as the field name too.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
}

impl<S> FromRequest<S> for UnifiedExtractRequest
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let content_type = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");

        let max_inputs = req.extensions().get::<super::admission::MaxInputs>().copied();
        let request = if content_type.starts_with("multipart/form-data") {
            parse_multipart_extract_request(req, state).await?
        } else if is_json_content_type(content_type) {
            parse_json_extract_request(req).await?
        } else {
            return Err(ApiError::with_message(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ErrorCode::UnsupportedMediaType,
                crate::error::XbergError::validation(
                    "Expected Content-Type application/json or multipart/form-data for extraction",
                )
                .to_string(),
            ));
        };
        if let Some(super::admission::MaxInputs(limit)) = max_inputs
            && request.inputs.len() > limit
        {
            return Err(ApiError::validation(crate::error::XbergError::validation(
                crate::core::config::request_limits::too_many_inputs_message(request.inputs.len(), limit),
            )));
        }
        Ok(request)
    }
}

fn is_json_content_type(content_type: &str) -> bool {
    let lower = content_type.to_ascii_lowercase();
    lower.starts_with("application/json") || lower.contains("+json")
}

async fn parse_json_extract_request(req: Request) -> Result<UnifiedExtractRequest, ApiError> {
    let bytes = to_bytes(req.into_body(), usize::MAX).await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            crate::error::XbergError::Other("Failed to read request body".to_string()),
        )
    })?;
    let raw: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            crate::error::XbergError::validation(format!("Invalid extraction request JSON: {e}")),
        )
    })?;
    drop(bytes);
    if let Some(config) = raw.get("config").filter(|config| !config.is_null()) {
        validate_caller_config_value(config)?;
        check_request_config_shape(config)?;
    }
    if let Some(inputs) = raw.get("inputs") {
        validate_input_config_values(inputs)?;
    }
    let body: JsonUnifiedExtractRequest = serde_json::from_value(raw).map_err(|e| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            crate::error::XbergError::validation(format!("Invalid extraction request JSON: {e}")),
        )
    })?;

    let inputs = body
        .inputs
        .into_iter()
        .map(json_input_to_api_input)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(UnifiedExtractRequest {
        inputs,
        config: body.config,
        include_image_data: body.include_image_data,
        output_format: None,
        pdf_passwords: Vec::new(),
        use_toon: body
            .format
            .as_deref()
            .map(parse_wire_format)
            .transpose()?
            .unwrap_or(false),
    })
}

async fn parse_multipart_extract_request<S>(req: Request, state: &S) -> Result<UnifiedExtractRequest, ApiError>
where
    S: Send + Sync,
{
    let limit = req.extensions().get::<MaxFieldBytes>().copied().unwrap_or_default();
    let mut multipart = Multipart::from_request(req, state).await.map_err(|rejection| {
        ApiError::with_message(
            StatusCode::BAD_REQUEST,
            ErrorCode::InvalidMultipart,
            rejection.body_text(),
        )
    })?;

    let mut inputs = Vec::new();
    let mut config: Option<serde_json::Value> = None;
    let mut output_format = None;
    let mut pdf_passwords = Vec::new();
    let mut use_toon = false;
    let mut include_image_data = true;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::validation(crate::error::XbergError::validation(e.to_string())))?
    {
        let field_name = field.name().unwrap_or("").to_string();

        match field_name.as_str() {
            "file" | "files" => {
                let file_name = field.file_name().map(|s| s.to_string());
                let content_type = field.content_type().map(|s| s.to_string());
                let data = limit.read(field).await?;
                let mime_type = resolve_multipart_mime(content_type);

                inputs.push(ApiExtractInput::Bytes {
                    data,
                    mime_type,
                    file_name,
                    // Multipart file parts carry no per-part config; per-input
                    // overrides are expressed through the JSON `inputs` field.
                    config: None,
                    use_layout_for_markdown: None,
                    pdf_page_limit: None,
                });
            }
            "urls" => {
                let urls = limit.read_text(field).await?;
                inputs.extend(parse_urls_field(&urls)?);
            }
            "inputs" => {
                let raw_inputs = limit.read_text(field).await?;
                inputs.extend(parse_inputs_field(&raw_inputs)?);
            }
            "config" => {
                let config_str = limit.read_text(field).await?;

                let config_value: serde_json::Value = serde_json::from_str(&config_str).map_err(|e| {
                    ApiError::validation(crate::error::XbergError::validation(format!(
                        "Invalid extraction configuration: {}",
                        e
                    )))
                })?;
                validate_caller_config_value(&config_value)?;
                check_request_config_shape(&config_value)?;
                config = Some(config_value);
            }
            "output_format" => {
                let format_str = limit.read_text(field).await?;
                output_format = Some(parse_output_format(&format_str)?);
            }
            "pdf_password" => {
                let pwd = limit.read_text(field).await?;
                pdf_passwords.push(pwd);
            }
            "include_image_data" => {
                let value = limit.read_text(field).await?;
                include_image_data = value.trim().parse::<bool>().map_err(|_| {
                    ApiError::validation(crate::error::XbergError::validation(
                        "include_image_data must be a boolean (true or false)",
                    ))
                })?;
            }
            "format" => {
                let format_str = limit.read_text(field).await?;
                use_toon = parse_wire_format(&format_str)?;
            }
            unknown => return Err(unknown_multipart_field_error(unknown)),
        }
    }

    Ok(UnifiedExtractRequest {
        inputs,
        config,
        output_format,
        pdf_passwords,
        use_toon,
        include_image_data,
    })
}

fn resolve_multipart_mime(content_type: Option<String>) -> String {
    content_type.unwrap_or_else(|| crate::core::mime::OCTET_STREAM_MIME_TYPE.to_string())
}

fn parse_urls_field(raw: &str) -> Result<Vec<ApiExtractInput>, ApiError> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
        ApiError::validation(crate::error::XbergError::validation(format!(
            "Invalid urls field JSON: {e}"
        )))
    })?;

    match value {
        serde_json::Value::String(uri) => Ok(vec![ApiExtractInput::Uri {
            uri,
            mime_type: None,
            config: None,
            use_layout_for_markdown: None,
            pdf_page_limit: None,
        }]),
        serde_json::Value::Array(values) => values
            .into_iter()
            .map(|value| match value {
                serde_json::Value::String(uri) => Ok(ApiExtractInput::Uri {
                    uri,
                    mime_type: None,
                    config: None,
                    use_layout_for_markdown: None,
                    pdf_page_limit: None,
                }),
                _ => Err(ApiError::validation(crate::error::XbergError::validation(
                    "urls field must be a JSON string or array of strings",
                ))),
            })
            .collect(),
        _ => Err(ApiError::validation(crate::error::XbergError::validation(
            "urls field must be a JSON string or array of strings",
        ))),
    }
}

fn parse_inputs_field(raw: &str) -> Result<Vec<ApiExtractInput>, ApiError> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
        ApiError::validation(crate::error::XbergError::validation(format!(
            "Invalid inputs field JSON: {e}"
        )))
    })?;
    validate_input_config_values(&value)?;
    let inputs: Vec<JsonExtractInput> = serde_json::from_value(match value {
        serde_json::Value::Array(_) => value,
        other => serde_json::Value::Array(vec![other]),
    })
    .map_err(|e| {
        ApiError::validation(crate::error::XbergError::validation(format!(
            "Invalid inputs field shape: {e}"
        )))
    })?;

    inputs.into_iter().map(json_input_to_api_input).collect()
}

fn json_input_to_api_input(input: JsonExtractInput) -> Result<ApiExtractInput, ApiError> {
    match input {
        JsonExtractInput::Uri(uri) => Ok(ApiExtractInput::Uri {
            uri,
            mime_type: None,
            config: None,
            use_layout_for_markdown: None,
            pdf_page_limit: None,
        }),
        JsonExtractInput::Object(object) => object_to_api_input(*object),
    }
}

fn object_to_api_input(object: JsonExtractInputObject) -> Result<ApiExtractInput, ApiError> {
    let kind = object.kind.or(object.input_type).map(|kind| kind.to_ascii_lowercase());

    if matches!(kind.as_deref(), Some("bytes") | Some("base64")) || object.data.is_some() {
        let data = object.data.ok_or_else(|| {
            ApiError::validation(crate::error::XbergError::validation(
                "bytes input requires a base64 data field",
            ))
        })?;
        let decoded = STANDARD.decode(data).map_err(|e| {
            ApiError::validation(crate::error::XbergError::validation(format!(
                "Invalid base64 data field: {e}"
            )))
        })?;
        return Ok(ApiExtractInput::Bytes {
            data: Bytes::from(decoded),
            mime_type: object
                .mime_type
                .unwrap_or_else(|| crate::core::mime::OCTET_STREAM_MIME_TYPE.to_string()),
            file_name: object.filename,
            config: object.config,
            use_layout_for_markdown: object.use_layout_for_markdown,
            pdf_page_limit: object.pdf_page_limit,
        });
    }

    if matches!(kind.as_deref(), Some("text")) || object.text.is_some() {
        let text = object.text.ok_or_else(|| {
            ApiError::validation(crate::error::XbergError::validation("text input requires a text field"))
        })?;
        return Ok(ApiExtractInput::Bytes {
            data: Bytes::from(text),
            mime_type: object.mime_type.unwrap_or_else(|| "text/plain".to_string()),
            file_name: object.filename,
            config: object.config,
            use_layout_for_markdown: object.use_layout_for_markdown,
            pdf_page_limit: object.pdf_page_limit,
        });
    }

    if let Some(uri) = object.uri.or(object.url).or(object.path) {
        return Ok(ApiExtractInput::Uri {
            uri,
            mime_type: object.mime_type,
            config: object.config,
            use_layout_for_markdown: object.use_layout_for_markdown,
            pdf_page_limit: object.pdf_page_limit,
        });
    }

    Err(ApiError::validation(crate::error::XbergError::validation(
        "input must include one of uri, url, path, data, or text",
    )))
}

/// Whether the `format` field of an extract request asks for TOON rather than JSON.
fn parse_wire_format(format: &str) -> Result<bool, ApiError> {
    if format.eq_ignore_ascii_case("toon") {
        Ok(true)
    } else if format.eq_ignore_ascii_case("json") {
        Ok(false)
    } else {
        Err(ApiError::validation(crate::error::XbergError::validation(format!(
            "Invalid format: '{format}'. Valid values: 'json', 'toon'"
        ))))
    }
}

fn parse_output_format(format_str: &str) -> Result<crate::core::config::OutputFormat, ApiError> {
    let output_format = match format_str.to_lowercase().as_str() {
        "plain" => crate::core::config::OutputFormat::Plain,
        "markdown" => crate::core::config::OutputFormat::Markdown,
        "djot" => crate::core::config::OutputFormat::Djot,
        "html" => crate::core::config::OutputFormat::Html,
        "json" => crate::core::config::OutputFormat::Json,
        "doctags" => crate::core::config::OutputFormat::DocTags,
        _ => {
            return Err(ApiError::validation(crate::error::XbergError::validation(format!(
                "Invalid output_format: '{}'. Valid values: 'plain', 'markdown', 'djot', 'html', 'json', 'doctags'",
                format_str
            ))));
        }
    };
    Ok(output_format)
}

fn apply_multipart_config_fields(
    config: &mut crate::core::config::ExtractionConfig,
    output_format: Option<crate::core::config::OutputFormat>,
    pdf_passwords: Vec<String>,
) {
    if let Some(output_format) = output_format {
        config.output_format = output_format;
    }
    #[cfg(feature = "pdf")]
    {
        if !pdf_passwords.is_empty() {
            let pdf_opts = config.pdf_options.get_or_insert_with(Default::default);
            pdf_opts.passwords.get_or_insert_with(Vec::new).extend(pdf_passwords);
        }
    }
    #[cfg(not(feature = "pdf"))]
    let _ = pdf_passwords;
}

/// Health check endpoint handler.
///
/// GET /health
#[utoipa::path(
    get,
    path = "/health",
    tag = "health",
    responses(
        (status = 200, description = "Service is healthy", body = HealthResponse),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.health"))]
pub(crate) async fn health_handler() -> Json<HealthResponse> {
    let plugin_status = crate::plugins::startup_validation::PluginHealthStatus::check();

    Json(HealthResponse {
        status: "healthy".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        plugins: Some(super::types::PluginStatus {
            ocr_backends_count: plugin_status.ocr_backends_count,
            ocr_backends: plugin_status.ocr_backends,
            extractors_count: plugin_status.extractors_count,
            post_processors_count: plugin_status.post_processors_count,
        }),
    })
}

/// Prometheus metrics endpoint handler.
///
/// GET /admin/metrics
///
/// Returns the current OTel extraction metrics in the Prometheus text exposition format
/// (`text/plain; version=0.0.4`). Requires the `prometheus` feature.
///
/// The `SdkMeterProvider` backing these metrics is installed by
/// [`crate::telemetry::init_prometheus`] before this router's extraction service is built
/// (see `router_with_readiness`), so every extraction handled by this
/// router is reflected here. If a caller embeds a custom extraction pipeline instead of this
/// router, they must call `init_prometheus()` themselves before their first extraction, or
/// this endpoint scrapes an empty registry.
#[cfg(feature = "prometheus")]
#[utoipa::path(
    get,
    path = "/admin/metrics",
    tag = "health",
    responses(
        (status = 200, description = "Prometheus text-format extraction metrics", content_type = "text/plain"),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.metrics", skip(state)))]
pub(crate) async fn metrics_handler(
    State(state): State<ApiState>,
) -> Result<axum::response::Response<axum::body::Body>, ApiError> {
    use prometheus::Encoder;

    let metric_families = state.prometheus_registry.gather();
    let encoder = prometheus::TextEncoder::new();
    let mut buffer = Vec::new();
    encoder.encode(&metric_families, &mut buffer).map_err(|e| {
        ApiError::internal(crate::error::XbergError::Other(format!(
            "Failed to encode Prometheus metrics: {}",
            e
        )))
    })?;

    Ok(axum::response::Response::builder()
        .header(axum::http::header::CONTENT_TYPE, prometheus::TEXT_FORMAT)
        .body(axum::body::Body::from(buffer))
        .expect("valid response"))
}

/// Check whether TOON wire format was requested via the `Accept` header.
fn wants_toon(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("application/toon"))
}

/// Serialize extraction results as a TOON response.
fn toon_response(results: &impl serde::Serialize) -> Result<axum::response::Response<axum::body::Body>, ApiError> {
    let body = serde_toon::to_string(results).map_err(|e| {
        ApiError::internal(crate::error::XbergError::Other(format!(
            "Failed to serialize response to TOON: {}",
            e
        )))
    })?;
    Ok(axum::response::Response::builder()
        .header(axum::http::header::CONTENT_TYPE, "application/toon")
        .body(axum::body::Body::from(body))
        .expect("valid response"))
}

/// Extract endpoint handler.
///
/// POST /v2/extract
///
/// JSON requests place `include_image_data` at the request root, alongside `inputs` and `config`.
/// Multipart form data accepts:
/// - `files`: One or more files to extract
/// - `config` (optional): JSON extraction configuration (overrides server defaults)
/// - `include_image_data` (optional): Include image bytes as Base64 in `images[].data` (default `true`).
///   Set to `false` to omit `images[].data`.
/// - `format` (optional): Wire format for the response (`json` or `toon`, default: `json`).
///   Alternatively, set the `Accept: application/toon` header.
///
/// Returns an `ExtractionResult` envelope with extraction results and summary counts.
///
/// # Size Limits
///
/// Request body size limits are enforced at the router layer via `DefaultBodyLimit` and `RequestBodyLimitLayer`.
/// Default limits:
/// - Total request body: 100 MB (all files + form data combined)
/// - Individual multipart fields: 100 MB (controlled by Axum's `DefaultBodyLimit`)
///
/// Limits can be configured via environment variables or programmatically when creating the router.
/// If a request exceeds the size limit, it will be rejected with HTTP 413 (Payload Too Large).
///
/// The server's default config (loaded from xberg.toml/yaml/json via discovery)
/// is used as the base, and any per-request config overrides those defaults.
#[utoipa::path(
    post,
    path = "/v2/extract",
    tag = "extraction",
    request_body(
        content(
            (JsonUnifiedExtractRequest = "application/json"),
            (ExtractMultipartForm = "multipart/form-data"),
        )
    ),
    responses(
        (status = 200, description = "Extraction successful", body = crate::core::config::ExtractionResult),
        (status = 400, description = "Bad request", body = crate::api::types::ErrorResponse),
        (status = 413, description = "Payload too large", body = crate::api::types::ErrorResponse),
        (status = 415, description = "Unsupported Content-Type", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
        (status = 503, description = "Server busy - every request admission slot was busy at the request deadline", body = crate::api::types::ErrorResponse),
        (status = 504, description = "Gateway timeout - the extraction exceeded its time limit or the request exceeded its deadline, including while waiting for a document slot", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(
    feature = "otel",
    tracing::instrument(
        name = "api.extract",
        skip(state, headers, permit, request),
        fields(files_count = tracing::field::Empty)
    )
)]
pub(crate) async fn extract_handler(
    State(state): State<ApiState>,
    headers: HeaderMap,
    permit: Option<axum::Extension<super::admission::AdmissionPermit>>,
    mut request: UnifiedExtractRequest,
) -> Result<axum::response::Response<axum::body::Body>, ApiError> {
    let use_toon = wants_toon(&headers) || request.use_toon;

    #[cfg(feature = "otel")]
    tracing::Span::current().record("files_count", request.inputs.len());

    let mut final_config = request.resolve_config(&state.default_config, state.allow_caller_llm_env_credentials)?;
    enforce_and_apply_api_uri_policy(&request.inputs, &mut final_config, state.allow_local_uri_inputs)?;
    apply_multipart_config_fields(&mut final_config, request.output_format, request.pdf_passwords);
    let mut inputs = UnifiedExtractRequest::resolve_input_configs(
        request.inputs,
        &final_config,
        state.allow_caller_llm_env_credentials,
    )?;
    hold_inputs_to_server_limits(&mut inputs, &state.default_config);
    let cancel_on_drop = crate::cancellation::CancelOnDrop::new();
    let options = cancel_on_drop.options();
    let results = super::admission::run_holding_admission(permit.map(|axum::Extension(permit)| permit), async move {
        extract_unified_inputs(inputs, final_config, &options).await
    })
    .await??;
    cancel_on_drop.disarm();

    if !request.include_image_data {
        let value = super::response::serialize_results(results, false).map_err(|e| {
            ApiError::internal(crate::error::XbergError::Other(format!(
                "Failed to serialize extraction response: {e}"
            )))
        })?;
        return if use_toon {
            toon_response(&value)
        } else {
            Ok(Json(value).into_response())
        };
    }
    if use_toon {
        toon_response(&results)
    } else {
        Ok(Json(results).into_response())
    }
}

async fn extract_unified_inputs(
    inputs: Vec<ResolvedApiExtractInput>,
    config: crate::core::config::ExtractionConfig,
    options: &crate::cancellation::ExtractOptions,
) -> Result<ExtractionResult, ApiError> {
    if inputs.is_empty() {
        return Err(ApiError::validation(crate::error::XbergError::validation(
            "No inputs provided for extraction",
        )));
    }

    let inputs = inputs
        .into_iter()
        .map(ResolvedApiExtractInput::into_core_input)
        .collect();
    let mut result = crate::extract_batch_with_options(inputs, &config, options)
        .await
        .map_err(ApiError::from)?;
    super::error::hide_contained_panics(&mut result.errors);
    crate::core::config::remote_errors::redact_error_items(&mut result.errors);
    Ok(result)
}

fn enforce_and_apply_api_uri_policy(
    inputs: &[ApiExtractInput],
    config: &mut crate::core::config::ExtractionConfig,
    allow_local: bool,
) -> Result<(), ApiError> {
    let policy = RemotePolicy::http(allow_local, false);
    for input in inputs {
        if let ApiExtractInput::Uri { uri, .. } = input
            && policy.rejects_local(Some(uri))
        {
            return Err(ApiError::validation(crate::error::XbergError::validation(
                "Local path and file:// URI extraction are disabled for the HTTP API. Set XBERG_API_ALLOW_LOCAL_URI_INPUTS=1 to enable server-side local URI access.",
            )));
        }
    }
    policy.apply_local_path_policy(config);
    Ok(())
}

/// Formats endpoint handler.
///
/// GET /v2/formats
///
/// Returns all supported file extensions and their corresponding MIME types.
#[utoipa::path(
    get,
    path = "/v2/formats",
    tag = "health",
    responses(
        (status = 200, description = "Supported formats", body = Vec<crate::SupportedFormat>),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.formats"))]
pub(crate) async fn formats_handler() -> Json<Vec<crate::SupportedFormat>> {
    Json(crate::core::mime::list_supported_formats())
}

/// Cache stats endpoint handler.
///
/// GET /admin/cache/stats
///
/// # Errors
///
/// Returns `ApiError::Internal` if the cache metadata retrieval fails.
#[utoipa::path(
    get,
    path = "/admin/cache/stats",
    tag = "cache",
    responses(
        (status = 200, description = "Cache statistics", body = CacheStatsResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.cache_stats"))]
pub(crate) async fn cache_stats_handler() -> Result<Json<CacheStatsResponse>, ApiError> {
    let cache_dir = crate::cache_dir::resolve_cache_base();

    let stats = cache::get_cache_metadata(&cache_dir).map_err(ApiError::internal)?;

    Ok(Json(CacheStatsResponse {
        directory: String::new(),
        total_files: stats.total_files,
        total_size_mb: stats.total_size_mb,
        available_space_mb: stats.available_space_mb,
        oldest_file_age_days: stats.oldest_file_age_days,
        newest_file_age_days: stats.newest_file_age_days,
    }))
}

/// Clear the Xberg-managed cache. Shared Hugging Face Hub cache files are excluded.
///
/// DELETE /admin/cache/clear
///
/// # Errors
///
/// Returns `ApiError::Internal` if the cache clearing operation fails.
#[utoipa::path(
    delete,
    path = "/admin/cache/clear",
    tag = "cache",
    responses(
        (status = 200, description = "Xberg-managed cache cleared; shared Hugging Face cache excluded", body = CacheClearResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.cache_clear"))]
pub(crate) async fn cache_clear_handler() -> Result<Json<CacheClearResponse>, ApiError> {
    clear_cache_at(&crate::cache_dir::resolve_cache_base())
}

/// The body of [`cache_clear_handler`] for a given cache directory.
fn clear_cache_at(cache_dir: &std::path::Path) -> Result<Json<CacheClearResponse>, ApiError> {
    let (removed_files, freed_mb) = cache::clear_cache_directory(cache_dir).map_err(ApiError::internal)?;

    Ok(Json(CacheClearResponse {
        directory: String::new(),
        removed_files,
        freed_mb,
    }))
}

/// Version endpoint handler.
///
/// GET /v2/version
///
/// Returns the current xberg version.
#[utoipa::path(
    get,
    path = "/v2/version",
    tag = "health",
    responses(
        (status = 200, description = "Version information", body = VersionResponse),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.version"))]
pub(crate) async fn version_handler() -> Json<VersionResponse> {
    Json(VersionResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// MIME type detection endpoint handler.
///
/// POST /v2/detect
///
/// Accepts multipart form data with a single file and returns its detected MIME type, resolved from
/// the content and the filename as extraction resolves it.
///
/// # Errors
///
/// Returns `ApiError::Validation` if no file is provided.
/// Returns `ApiError::Internal` if MIME type detection fails.
#[utoipa::path(
    post,
    path = "/v2/detect",
    tag = "extraction",
    request_body(content = DetectMultipartForm, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "MIME type detected", body = DetectResponse),
        (status = 400, description = "Bad request - no file provided", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
        (status = 503, description = "Server busy - every detection slot was busy at the request deadline", body = crate::api::types::ErrorResponse),
        (status = 504, description = "Gateway timeout - the request exceeded its deadline", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(
    feature = "otel",
    tracing::instrument(name = "api.detect", skip(state, limit, multipart))
)]
pub(crate) async fn detect_handler(
    State(state): State<ApiState>,
    limit: Option<axum::Extension<MaxFieldBytes>>,
    MultipartApi(mut multipart): MultipartApi,
) -> Result<Json<DetectResponse>, ApiError> {
    let limit = limit.map(|axum::Extension(limit)| limit).unwrap_or_default();
    let mut file_data: Option<(Bytes, Option<String>)> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::validation(crate::error::XbergError::validation(e.to_string())))?
    {
        let field_name = field.name().unwrap_or("").to_string();

        if field_name == "file" || field_name == "files" {
            let file_name = field.file_name().map(|s| s.to_string());
            let data = limit.read(field).await?;
            file_data = Some((data, file_name));
            break;
        }
    }

    let (data, file_name) = file_data.ok_or_else(|| {
        ApiError::validation(crate::error::XbergError::validation(
            "No file provided for MIME type detection. Upload a file with field name 'file' or 'files'.",
        ))
    })?;

    let limits = state.default_config.security_limits.clone().unwrap_or_default();
    let mime_type = crate::core::mime::detect_or_validate_bytes(
        &data,
        file_name.as_deref(),
        None,
        state.default_config.mime_detection_policy,
        &limits,
    )?;

    Ok(Json(DetectResponse {
        mime_type,
        filename: file_name,
    }))
}

/// Model manifest endpoint handler.
///
/// GET /admin/cache/manifest
///
/// Returns the expected model files with checksums and sizes.
#[utoipa::path(
    get,
    path = "/admin/cache/manifest",
    tag = "cache",
    responses(
        (status = 200, description = "Model manifest", body = ManifestResponse),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.cache_manifest"))]
pub(crate) async fn cache_manifest_handler() -> Json<ManifestResponse> {
    let models: Vec<ManifestEntryResponse> = crate::models::manifest()
        .into_iter()
        .map(|e| ManifestEntryResponse {
            family: e.family,
            repo: e.repo,
            revision: e.revision,
            relative_path: e.relative_path,
            sha256: e.sha256,
            size_bytes: e.size_bytes,
            source_url: e.source_url,
        })
        .collect();

    let total_size_bytes: u64 = models.iter().map(|e| e.size_bytes).sum();
    let model_count = models.len();

    Json(ManifestResponse {
        xberg_version: env!("CARGO_PKG_VERSION").to_string(),
        total_size_bytes,
        model_count,
        models,
    })
}

/// Cache warm endpoint handler.
///
/// POST /admin/cache/warm
///
/// Eagerly downloads required models. Hugging Face artifacts remain in the
/// standard HF cache selected by `HF_HUB_CACHE`, `HF_HOME`, or platform defaults.
/// Optionally downloads embedding models when the `embeddings` feature is enabled.
///
/// # Errors
///
/// Returns `ApiError::Internal` if model downloading fails.
/// Returns `ApiError::Validation` if an unknown embedding preset is requested
/// or a requested model-warming feature is not enabled.
#[utoipa::path(
    post,
    path = "/admin/cache/warm",
    tag = "cache",
    request_body = WarmRequest,
    responses(
        (status = 200, description = "Models warmed", body = WarmResponse),
        (status = 400, description = "Bad request - unknown or empty model name, or requested warmer feature is unavailable", body = crate::api::types::ErrorResponse),
        (status = 408, description = "Request timeout - the request body did not arrive in time", body = crate::api::types::ErrorResponse),
        (status = 415, description = "Unsupported Content-Type", body = crate::api::types::ErrorResponse),
        (status = 422, description = "Unprocessable entity - invalid JSON body", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
        (status = 502, description = "Bad gateway - upstream model download failed", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(feature = "otel", tracing::instrument(name = "api.cache_warm", skip(request)))]
pub(crate) async fn cache_warm_handler(JsonApi(request): JsonApi<WarmRequest>) -> Result<Json<WarmResponse>, ApiError> {
    if let Some(ref name) = request.embedding_model
        && name.trim().is_empty()
    {
        return Err(ApiError::validation(crate::error::XbergError::validation(
            "Field 'embedding_model' must not be empty. Omit the field or provide a valid preset name.",
        )));
    }
    if let Some(ref name) = request.ner_model
        && name.trim().is_empty()
    {
        return Err(ApiError::validation(crate::error::XbergError::validation(
            "Field 'ner_model' must not be empty. Omit the field or provide a valid model name.",
        )));
    }

    run_blocking_warm(move || warm_models(request)).await.map(Json)
}

/// Run model warm-up, which downloads and reads files, on the blocking thread pool.
async fn run_blocking_warm<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || span.in_scope(work))
        .await
        .map_err(|join_error| {
            ApiError::internal(match join_error.try_into_panic() {
                Ok(payload) => crate::error::XbergError::contained_panic("cache warm task", payload.as_ref()),
                Err(cancelled) => crate::error::XbergError::Other(format!("cache warm task failed: {cancelled}")),
            })
        })?
}

/// Download the models a validated warm request names. Blocking.
fn warm_models(request: WarmRequest) -> Result<WarmResponse, ApiError> {
    let options = cache_admin::WarmOptions::for_server_request(&cache_admin::ServerWarmRequest {
        all_embeddings: request.all_embeddings,
        embedding_model: request.embedding_model.as_deref(),
        all_reranker_models: request.all_reranker_models,
        reranker_model: request.reranker_model.as_deref(),
        all_sparse_embedding_models: request.all_sparse_embedding_models,
        sparse_embedding_model: request.sparse_embedding_model.as_deref(),
        all_late_interaction_models: request.all_late_interaction_models,
        late_interaction_model: request.late_interaction_model.as_deref(),
        all_whisper_models: request.all_whisper_models,
        whisper_model: request.whisper_model.as_deref(),
        ner: request.ner,
        ner_model: request.ner_model.as_deref(),
        all_ner_models: request.all_ner_models,
    })
    .map_err(ApiError::validation)?;
    let report = cache_admin::warm(&options).map_err(warm_failure)?;

    let mut downloaded: Vec<String> = Vec::new();
    let mut already_cached: Vec<String> = Vec::new();
    for model in report.models {
        match model.status {
            WarmStatus::AlreadyCached => already_cached.push(model.label),
            WarmStatus::Downloaded | WarmStatus::Available => downloaded.push(model.label),
        }
    }

    Ok(WarmResponse {
        cache_dir: String::new(),
        downloaded,
        already_cached,
    })
}

/// Word a failed warm-up for an HTTP client.
fn warm_failure(error: cache_admin::WarmError) -> ApiError {
    use cache_admin::WarmError;

    let context = error.to_string();
    match error {
        WarmError::PaddleOcr(source) => ApiError::bad_gateway(source),
        WarmError::FormulaRecognition(source) => opaque_download_error(&context, &source),
        WarmError::Layout(source) | WarmError::LayoutModel { source, .. } | WarmError::Whisper { source, .. } => {
            opaque_download_error(&context, &source)
        }
        WarmError::Embedding { source, .. }
        | WarmError::Reranker { source, .. }
        | WarmError::SparseEmbedding { source, .. }
        | WarmError::LateInteraction { source, .. }
        | WarmError::Ner { source, .. } => download_error(&context, &source),
    }
}

/// A 502 for a failed model download: `context` with the error's public message, the full error
/// logged.
fn download_error(context: &str, error: &crate::error::XbergError) -> ApiError {
    let full_message = error.to_string();
    tracing::error!(error = %full_message, "{context}");
    let public = crate::core::config::remote_errors::public_error_message(error, &full_message);
    ApiError::with_message(
        axum::http::StatusCode::BAD_GATEWAY,
        ErrorCode::Network,
        format!("{context}: {public}"),
    )
}

/// A 502 for a failed model download whose error is not an `XbergError` and may name a path:
/// the client gets only `context`, the full error is logged.
fn opaque_download_error(context: &str, error: &dyn std::fmt::Display) -> ApiError {
    tracing::error!(error = %error, "{context}");
    ApiError::with_message(axum::http::StatusCode::BAD_GATEWAY, ErrorCode::Network, context)
}

/// Resolve the timeout applied to an async extraction job's `tokio::time::timeout` wrapper.
///
/// `server_timeout_secs` (`ApiState::job_timeout_secs`) caps every job: a non-zero
/// `extraction_timeout_secs` in the effective config applies only when it is shorter, and `0`
/// takes the server value. A `server_timeout_secs` of `0` leaves the config value as it is.
#[cfg(feature = "api")]
pub(super) fn resolve_job_timeout_secs(request_timeout_secs: u64, server_timeout_secs: u64) -> u64 {
    match (request_timeout_secs, server_timeout_secs) {
        (0, server) => server,
        (request, 0) => request,
        (request, server) => request.min(server),
    }
}

#[cfg(feature = "api")]
async fn timeout_extraction<F>(
    duration: std::time::Duration,
    cancel_token: Option<crate::cancellation::CancellationToken>,
    future: F,
) -> Result<F::Output, tokio::time::error::Elapsed>
where
    F: std::future::Future,
{
    let mut future = std::pin::pin!(future);
    match crate::core::extractor::time_limit::await_outer(&mut future, duration, cancel_token.as_ref()).await {
        Ok(output) => Ok(output),
        Err(elapsed) => {
            if let Some(token) = cancel_token {
                token.cancel();
            }
            Err(elapsed)
        }
    }
}

/// Submit an async extraction job.
///
/// POST /v2/extract-async
///
/// JSON requests place `include_image_data` at the request root, alongside `inputs` and `config`.
/// Multipart form data accepts:
/// - `files`: One or more files to extract
/// - `config` (optional): JSON extraction configuration
/// - `include_image_data` (optional): Include image bytes as Base64 in `images[].data` (default `true`);
///   omission applies to the completed job result and retains metadata.
///
/// Returns immediately with a job ID. Poll `GET /v2/jobs/{job_id}` for status.
///
/// # Size Limits
///
/// Request body size limits are enforced at the router layer via `DefaultBodyLimit` and `RequestBodyLimitLayer`.
/// Default limits:
/// - Total request body: 100 MB (all files + form data combined)
/// - Individual multipart fields: 100 MB (controlled by Axum's `DefaultBodyLimit`)
///
/// Limits can be configured via environment variables or programmatically when creating the router.
/// If a request exceeds the size limit, it will be rejected with HTTP 413 (Payload Too Large).
#[cfg(feature = "api")]
#[utoipa::path(
    post,
    path = "/v2/extract-async",
    tag = "extraction",
    request_body(
        content(
            (JsonUnifiedExtractRequest = "application/json"),
            (ExtractMultipartForm = "multipart/form-data"),
        )
    ),
    responses(
        (status = 202, description = "Job accepted", body = AsyncJobResponse),
        (status = 400, description = "Bad request", body = crate::api::types::ErrorResponse),
        (status = 413, description = "Payload too large", body = crate::api::types::ErrorResponse),
        (status = 415, description = "Unsupported Content-Type", body = crate::api::types::ErrorResponse),
        // Returned below when MAX_ACTIVE_JOBS is reached. Declared for the same reason as
        // 415: an undeclared status that the handler can actually return is a contract
        // violation, and the API conformance suite fails on it. ~keep
        (status = 429, description = "Too many active jobs", body = crate::api::types::ErrorResponse),
        (status = 503, description = "Server busy - every request admission slot was busy at the request deadline", body = crate::api::types::ErrorResponse),
        (status = 504, description = "Gateway timeout - the extraction exceeded its time limit or the request exceeded its deadline, including while waiting for a document slot", body = crate::api::types::ErrorResponse),
    )
)]
pub(crate) async fn extract_async_handler(
    State(state): State<ApiState>,
    _capacity: JobCapacity,
    mut request: UnifiedExtractRequest,
) -> Result<axum::response::Response, ApiError> {
    if request.inputs.is_empty() {
        return Err(ApiError::validation(crate::error::XbergError::validation(
            "No inputs provided",
        )));
    }

    let mut effective_config = request.resolve_config(&state.default_config, state.allow_caller_llm_env_credentials)?;
    enforce_and_apply_api_uri_policy(&request.inputs, &mut effective_config, state.allow_local_uri_inputs)?;
    apply_multipart_config_fields(&mut effective_config, request.output_format, request.pdf_passwords);
    let input_bytes = request.inputs.iter().map(ApiExtractInput::held_bytes).sum();
    let mut inputs = UnifiedExtractRequest::resolve_input_configs(
        request.inputs,
        &effective_config,
        state.allow_caller_llm_env_credentials,
    )?;
    hold_inputs_to_server_limits(&mut inputs, &state.default_config);
    let Some(reservation) = state.job_store.reserve_bytes(input_bytes) else {
        return Err(queued_bytes_error());
    };
    // Created after the last fallible step: a rejected submission must not hold a slot. The
    // authoritative check, since `JobCapacity` only turns away a full store before the body is read. ~keep
    let Some(job_id) = state.job_store.create_job() else {
        return Err(too_many_jobs_error());
    };
    let cancel_token = state.job_store.cancellation_token(&job_id);

    // Built before spawning so a task dropped before its first poll (runtime shutdown)
    // still releases the job's slot. ~keep
    let guard = JobAbortGuard {
        store: Arc::clone(&state.job_store),
        job_id: job_id.clone(),
        _input_bytes: reservation,
    };
    tokio::spawn(run_extraction_job(
        guard,
        inputs,
        effective_config,
        cancel_token,
        request.include_image_data,
        state.job_timeout_secs,
    ));

    Ok((
        axum::http::StatusCode::ACCEPTED,
        axum::Json(AsyncJobResponse { job_id }),
    )
        .into_response())
}

#[cfg(feature = "api")]
pub(super) fn too_many_jobs_error() -> ApiError {
    ApiError::with_message(
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::TooManyRequests,
        "too many concurrent jobs; try again later",
    )
}

#[cfg(feature = "api")]
pub(super) fn queued_bytes_error() -> ApiError {
    ApiError::with_message(
        axum::http::StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::TooManyRequests,
        "queued job inputs are at the byte limit; try again later",
    )
}

/// Rejects a `POST /v2/extract-async` with 429 while the job store is full, by count or by the
/// declared `Content-Length` against the byte budget, ahead of the body extractor, so a submission that would be refused does not first buffer and parse its body.
#[cfg(feature = "api")]
pub(crate) struct JobCapacity;

#[cfg(feature = "api")]
impl axum::extract::FromRequestParts<ApiState> for JobCapacity {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &ApiState,
    ) -> Result<Self, Self::Rejection> {
        if state.job_store.active_count() >= super::jobs::MAX_ACTIVE_JOBS {
            return Err(too_many_jobs_error());
        }
        let declared_bytes = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        if !state.job_store.has_byte_room(declared_bytes) {
            return Err(queued_bytes_error());
        }
        Ok(Self)
    }
}

/// Run one async extraction job to its terminal state. `guard` fails the job if this
/// future is dropped or panics before it reports a result.
#[cfg(feature = "api")]
async fn run_extraction_job(
    guard: JobAbortGuard,
    inputs: Vec<ResolvedApiExtractInput>,
    effective_config: crate::core::config::ExtractionConfig,
    cancel_token: Option<crate::cancellation::CancellationToken>,
    include_image_data: bool,
    job_timeout_secs: u64,
) {
    let store = Arc::clone(&guard.store);
    let jid = guard.job_id.clone();

    // The job stays `Pending` until it holds one of the job execution slots, and its timeout
    // starts only once it runs. ~keep
    let Some(_slot) = store.acquire_execution_slot(&jid).await else {
        return;
    };
    store.set_running(&jid, super::jobs::now_rfc3339());

    let timeout_secs = resolve_job_timeout_secs(effective_config.extraction_timeout_secs, job_timeout_secs);
    let timeout_dur = std::time::Duration::from_secs(timeout_secs);
    let options = crate::cancellation::ExtractOptions {
        cancel: cancel_token.clone(),
        ..Default::default()
    };

    let extraction_fut = async {
        let results = extract_unified_inputs(inputs, effective_config, &options)
            .await
            .map_err(|e| e.body)?;
        super::response::serialize_results(results, include_image_data)
            .map_err(|e| job_error(ErrorCode::Serialization, format!("failed to serialize results: {e}")))
    };

    settle_job(&store, &jid, timeout_dur, cancel_token, extraction_fut).await;
}

/// Drive `extraction` to its terminal job state. On timeout the token is cancelled and the job
/// fails at once, but the extraction is then polled to the end: dropping it would free the
/// caller's execution slot while the blocking work it started still runs, so a timed-out job
/// would exceed the slot limit.
#[cfg(feature = "api")]
pub(super) async fn settle_job<F>(
    store: &super::jobs::JobStore,
    job_id: &str,
    timeout: std::time::Duration,
    cancel_token: Option<crate::cancellation::CancellationToken>,
    extraction: F,
) where
    F: std::future::Future<Output = Result<serde_json::Value, ErrorResponse>>,
{
    if let Some(token) = &cancel_token {
        token.set_job_limit(timeout);
    }
    let timeout_error = || {
        job_error(
            ErrorCode::Timeout,
            format!("extraction timed out after {}s", timeout.as_secs()),
        )
    };
    tokio::pin!(extraction);
    match timeout_extraction(timeout, cancel_token, &mut extraction).await {
        Ok(Ok(value)) => store.complete(job_id, value, super::jobs::now_rfc3339()),
        Ok(Err(e)) if e.code == ErrorCode::Timeout => {
            store.fail(job_id, timeout_error(), super::jobs::now_rfc3339());
        }
        Ok(Err(e)) => store.fail(job_id, e, super::jobs::now_rfc3339()),
        Err(_elapsed) => {
            store.fail(job_id, timeout_error(), super::jobs::now_rfc3339());
            let _ = extraction.await;
        }
    }
}

/// Fails the job when its task ends without reporting a result (extractor panic,
/// task dropped before or during its run at runtime shutdown) so it does not stay
/// `Pending` or `Running` and hold its slot forever. It cancels the job's token before
/// the job shows `Failed`, so blocking extraction that outlives the task stops. After a
/// normal completion or failure `abort` is a no-op.
#[cfg(feature = "api")]
pub(super) struct JobAbortGuard {
    pub(super) store: Arc<super::jobs::JobStore>,
    pub(super) job_id: String,
    /// Returned to the queue's byte budget once the job's task, and so its extraction, ends.
    pub(super) _input_bytes: super::jobs::ByteReservation,
}

#[cfg(feature = "api")]
impl Drop for JobAbortGuard {
    fn drop(&mut self) {
        self.store.abort(
            &self.job_id,
            "extraction task ended without a result".to_string(),
            super::jobs::now_rfc3339(),
        );
    }
}

/// Poll the status of an async extraction job.
///
/// GET /v2/jobs/{job_id}
///
/// Returns the current `JobStatus`. Once `state == completed` the `result`
/// field is populated; once `state == failed` the `error` field is populated.
/// Jobs expire 5 minutes after they finish and return 404 once evicted.
#[cfg(feature = "api")]
#[utoipa::path(
    get,
    path = "/v2/jobs/{job_id}",
    tag = "extraction",
    params(
        ("job_id" = String, Path, description = "Job ID returned by POST /v2/extract-async"),
    ),
    responses(
        (status = 200, description = "Job status", body = crate::api::types::JobStatus),
        (status = 404, description = "Job not found or expired", body = crate::api::types::ErrorResponse),
    )
)]
pub(crate) async fn job_status_handler(
    State(state): State<ApiState>,
    axum::extract::Path(job_id): axum::extract::Path<String>,
) -> Result<axum::response::Response, ApiError> {
    match state.job_store.get(&job_id) {
        Some(snapshot) => {
            let body = snapshot.to_json().map_err(|e| {
                ApiError::with_message(
                    axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Serialization,
                    format!("failed to serialize job status: {e}"),
                )
            })?;
            Ok(([(axum::http::header::CONTENT_TYPE, "application/json")], body).into_response())
        }
        None => Err(ApiError::with_message(
            axum::http::StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            format!("Job '{}' not found or expired", job_id),
        )),
    }
}

/// Cancel a pending or running async extraction job.
///
/// DELETE /v2/jobs/{job_id}
///
/// A pending job is removed from the queue; a running job's extraction is
/// signalled to stop cooperatively at its next checkpoint. Both transition to
/// `cancelled` and return the updated `JobStatus`. A job that already reached
/// `completed`, `failed`, or `cancelled` cannot be cancelled again and returns
/// 409. Jobs expire 5 minutes after they finish and return 404 once evicted,
/// as with `GET /v2/jobs/{job_id}`.
#[cfg(feature = "api")]
#[utoipa::path(
    delete,
    path = "/v2/jobs/{job_id}",
    tag = "extraction",
    params(
        ("job_id" = String, Path, description = "Job ID returned by POST /v2/extract-async"),
    ),
    responses(
        (status = 200, description = "Job cancelled", body = crate::api::types::JobStatus),
        (status = 404, description = "Job not found or expired", body = crate::api::types::ErrorResponse),
        (status = 409, description = "Job already reached a terminal state", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(
    feature = "otel",
    tracing::instrument(
        name = "api.cancel_job",
        skip(state),
        fields(job_id = %job_id, outcome = tracing::field::Empty)
    )
)]
pub(crate) async fn cancel_job_handler(
    State(state): State<ApiState>,
    axum::extract::Path(job_id): axum::extract::Path<String>,
) -> Result<axum::Json<JobStatusResponse>, ApiError> {
    let outcome = state.job_store.cancel(&job_id, super::jobs::now_rfc3339());

    #[cfg(feature = "otel")]
    tracing::Span::current().record(
        "outcome",
        match &outcome {
            super::jobs::CancelOutcome::Cancelled(_) => "cancelled",
            super::jobs::CancelOutcome::Conflict(_) => "conflict",
            super::jobs::CancelOutcome::NotFound => "not_found",
        },
    );

    match outcome {
        super::jobs::CancelOutcome::Cancelled(status) => Ok(axum::Json(status)),
        super::jobs::CancelOutcome::Conflict(status) => Err(ApiError::with_message(
            axum::http::StatusCode::CONFLICT,
            ErrorCode::Conflict,
            format!(
                "Job '{}' already reached state '{:?}' and cannot be cancelled",
                job_id, status.state
            ),
        )),
        super::jobs::CancelOutcome::NotFound => Err(ApiError::with_message(
            axum::http::StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            format!("Job '{}' not found or expired", job_id),
        )),
    }
}

/// Handler for 404 Not Found errors.
///
/// Returns a JSON error response instead of the default plain text.
pub async fn not_found_handler() -> ApiError {
    ApiError::with_message(
        axum::http::StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        "The requested resource was not found",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::cache_admin::ner_warm_label;
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
        routing::{get, post},
    };
    use tower::ServiceExt;

    fn test_router() -> Router {
        test_router_with_store(std::sync::Arc::new(crate::api::jobs::JobStore::new()))
    }

    fn test_api_state(job_store: Arc<crate::api::jobs::JobStore>) -> ApiState {
        ApiState {
            default_config: std::sync::Arc::new(crate::ExtractionConfig::default()),
            #[cfg(feature = "api")]
            job_store,
            #[cfg(feature = "api")]
            job_timeout_secs: crate::core::ServerConfig::default().job_timeout_secs,
            allow_local_uri_inputs: false,
            allow_caller_llm_env_credentials: false,
            #[cfg(feature = "prometheus")]
            prometheus_registry: crate::telemetry::init_prometheus(),
        }
    }

    fn test_router_with_store(job_store: Arc<crate::api::jobs::JobStore>) -> Router {
        #[allow(unused_mut)]
        let mut router = Router::new()
            .route("/version", get(version_handler))
            .route("/detect", post(detect_handler))
            .route("/cache/manifest", get(cache_manifest_handler))
            .route("/cache/warm", post(cache_warm_handler));

        #[cfg(feature = "api")]
        let router = router
            .route("/extract-async", post(extract_async_handler))
            .route("/jobs/{job_id}", get(job_status_handler).delete(cancel_job_handler));

        router.with_state(test_api_state(job_store))
    }

    /// Build a `multipart/form-data` request carrying a single named text field.
    fn multipart_request_with_field(boundary: &str, field_name: &str, value: &str) -> Request<Body> {
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field_name}\"\r\n\r\n{value}\r\n--{boundary}--\r\n"
        );
        Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(Body::from(body))
            .expect("valid multipart request")
    }

    fn multipart_file_request(
        boundary: &str,
        filename: &str,
        content_type: &str,
        data: &[u8],
        config: Option<&str>,
    ) -> Request<Body> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
        if let Some(config) = config {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"config\"\r\n\r\n{config}\r\n")
                    .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

        Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(Body::from(body))
            .expect("valid multipart request")
    }

    async fn extracted_mime_from_multipart(request: Request<Body>) -> String {
        let mut parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("multipart extraction request must parse");
        let config = parsed
            .resolve_config(&crate::ExtractionConfig::default(), false)
            .expect("multipart config must resolve");
        let inputs = UnifiedExtractRequest::resolve_input_configs(parsed.inputs, &config, false).unwrap();
        let result = extract_unified_inputs(inputs, config, &crate::cancellation::ExtractOptions::new())
            .await
            .expect("multipart input must extract");
        assert_eq!(result.results.len(), 1);
        result.results[0].mime_type.to_string()
    }

    #[tokio::test]
    async fn should_detect_multipart_json_content_despite_txt_filename_by_default() {
        let request = multipart_file_request(
            "prefercontentboundary",
            "report.txt",
            crate::core::mime::OCTET_STREAM_MIME_TYPE,
            br#"{"kind":"report"}"#,
            None,
        );

        assert_eq!(extracted_mime_from_multipart(request).await, "application/json");
    }

    #[tokio::test]
    async fn should_detect_multipart_json_content_despite_txt_filename_in_content_only_mode() {
        let request = multipart_file_request(
            "contentonlyboundary",
            "report.txt",
            crate::core::mime::OCTET_STREAM_MIME_TYPE,
            br#"{"kind":"report"}"#,
            Some(r#"{"mime_detection_policy":"content_only"}"#),
        );

        assert_eq!(extracted_mime_from_multipart(request).await, "application/json");
    }

    #[tokio::test]
    async fn should_keep_specific_multipart_content_type_authoritative() {
        let request = multipart_file_request(
            "explicitmimeboundary",
            "report.json",
            "text/plain",
            br#"{"kind":"report"}"#,
            Some(r#"{"mime_detection_policy":"content_only"}"#),
        );

        assert_eq!(extracted_mime_from_multipart(request).await, "text/plain");
    }

    #[test]
    fn should_parse_json_multipart_output_format() {
        assert_eq!(
            parse_output_format("json").expect("json is a built-in output format"),
            crate::core::config::OutputFormat::Json
        );
    }

    #[test]
    fn should_parse_doctags_multipart_output_format() {
        assert_eq!(
            parse_output_format("doctags").expect("doctags is a built-in output format"),
            crate::core::config::OutputFormat::DocTags
        );
    }

    #[test]
    fn should_reject_unknown_multipart_output_format() {
        let error =
            parse_output_format("registered-later").expect_err("multipart output formats must be built-in names");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(error.body.code, ErrorCode::Validation);
        assert_eq!(
            error.body.message,
            concat!(
                "Validation error: Invalid output_format: 'registered-later'. Valid values: ",
                "'plain', 'markdown', 'djot', 'html', 'json', 'doctags'"
            )
        );
    }

    /// An unknown multipart field must be rejected, not silently dropped (#248).
    ///
    /// Before the fix the catch-all match arm was `_ => {}`, so a misspelled
    /// field name (`configuration` instead of `config`) was discarded and the
    /// request quietly succeeded against the server defaults — the caller's
    /// settings vanished with no signal at all.
    #[tokio::test]
    async fn should_reject_unknown_multipart_field_naming_the_offending_field() {
        let request = multipart_request_with_field("unknownfieldboundary", "configuration", "{}");

        let error = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect_err("an unknown multipart field must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(error.body.code, ErrorCode::Validation);
        assert_eq!(
            error.body.message,
            "Validation error: Unknown multipart field 'configuration'. \
             Accepted fields: file, files, urls, inputs, config, output_format, pdf_password, format, include_image_data"
        );
    }

    /// Every allowlisted multipart field name must still be accepted (#248).
    ///
    /// Guards the rejection above against over-reach — a stricter boundary is
    /// only correct if it does not break the documented field names.
    #[tokio::test]
    async fn should_accept_every_allowlisted_multipart_field_name() {
        for field_name in ACCEPTED_EXTRACT_MULTIPART_FIELDS {
            // Give each field a payload its own parser accepts.
            let value = match field_name {
                "urls" | "inputs" => "[]",
                "config" => "{}",
                "output_format" => "markdown",
                "include_image_data" => "true",
                "format" => "json",
                _ => "x",
            };
            let request = multipart_request_with_field("allowlistboundary", field_name, value);

            // Assert on the *name* check specifically: a payload-level complaint
            // would be a different (and legitimate) error, but no allowlisted
            // name may ever be rejected as unknown.
            if let Err(error) = UnifiedExtractRequest::from_request(request, &()).await {
                assert!(
                    !error.body.message.contains("Unknown multipart field"),
                    "allowlisted field '{field_name}' was rejected as unknown: {}",
                    error.body.message
                );
            }
        }
    }

    /// A per-input `config` must reach that input's `ExtractInput::config` (#247).
    ///
    /// The engine merges `ExtractInput::config` over the request config via
    /// `ExtractionConfig::with_file_overrides`, but the HTTP layer never populated
    /// it, so one config was forced onto every input in a batch. The second input
    /// asserts the override stays scoped to the input that declared it.
    #[tokio::test]
    async fn should_thread_per_input_config_override_into_core_input() {
        let body = serde_json::json!({
            "inputs": [
                {"uri": "https://example.com/scanned.pdf", "config": {"ocr_mode": {"mode": "force"}}, "pdf_page_limit": 2},
                {"uri": "https://example.com/plain.pdf"}
            ]
        });

        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid json request");

        let parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("per-input config must parse");

        let core_inputs: Vec<_> =
            UnifiedExtractRequest::resolve_input_configs(parsed.inputs, &crate::ExtractionConfig::default(), false)
                .unwrap()
                .into_iter()
                .map(ResolvedApiExtractInput::into_core_input)
                .collect();

        assert_eq!(core_inputs[0].pdf_page_limit, Some(2));
        assert_eq!(core_inputs[1].pdf_page_limit, None);
        assert_eq!(core_inputs.len(), 2, "both inputs must survive parsing");
        assert_eq!(
            core_inputs[0]
                .config
                .as_ref()
                .and_then(|config| config.ocr_mode.clone()),
            Some(crate::OcrMode::Force),
            "the first input's force_ocr override must reach ExtractInput::config"
        );
        assert!(
            core_inputs[1].config.is_none(),
            "an input that declared no config must not inherit its sibling's override"
        );
    }

    #[test]
    fn a_warm_request_with_an_unknown_field_is_refused() {
        let error = serde_json::from_str::<WarmRequest>(r#"{"all_embedding": true}"#).expect_err("refused");

        assert!(error.to_string().contains("all_embedding"), "{error}");
    }

    #[tokio::test]
    async fn should_refuse_an_unknown_field_or_format_of_a_json_extract_body() {
        for (body, named) in [
            (
                serde_json::json!({"inputs": ["a.pdf"], "output_format": "markdown"}),
                "output_format",
            ),
            (serde_json::json!({"inputs": ["a.pdf"], "configs": {}}), "configs"),
            (
                serde_json::json!({"inputs": [{"uri": "a.pdf", "pdf_page_limits": 1}]}),
                "pdf_page_limits",
            ),
            (serde_json::json!({"inputs": ["a.pdf"], "format": "yaml"}), "yaml"),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/extract")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();

            let error = parse_json_extract_request(request).await.expect_err("refused");

            assert_eq!(error.status, StatusCode::BAD_REQUEST, "{named}");
            let message = serde_json::to_value(&error.body).expect("serializes")["message"].to_string();
            assert!(message.contains(named), "{message}");
        }
    }

    #[cfg(feature = "html")]
    #[tokio::test]
    async fn json_extract_request_decodes_base64_and_flags() {
        let body = serde_json::json!({
            "inputs": [
                {"kind": "bytes", "data": "aGVsbG8=", "mime_type": "text/plain", "filename": "a.txt"},
                "https://example.com/doc.pdf"
            ],
            "include_image_data": false,
            "format": "TOON"
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let parsed = parse_json_extract_request(request).await.unwrap();
        assert!(parsed.use_toon);
        assert!(!parsed.include_image_data);
        assert_eq!(parsed.inputs.len(), 2);
        match &parsed.inputs[0] {
            ApiExtractInput::Bytes {
                data,
                mime_type,
                file_name,
                ..
            } => {
                assert_eq!(&data[..], b"hello");
                assert_eq!(mime_type, "text/plain");
                assert_eq!(file_name.as_deref(), Some("a.txt"));
            }
            _ => panic!("expected bytes input"),
        }
        assert!(matches!(&parsed.inputs[1], ApiExtractInput::Uri { uri, .. } if uri == "https://example.com/doc.pdf"));
    }

    #[cfg(feature = "html")]
    #[tokio::test]
    async fn rest_preserves_omitted_per_input_html_settings() {
        use crate::core::config::{HtmlOutputConfig, HtmlTheme};

        let operator = crate::ExtractionConfig {
            html_output: Some(HtmlOutputConfig {
                theme: HtmlTheme::Dark,
                class_prefix: "operator-".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let body = serde_json::json!({
            "config": {"html_output": {"class_prefix": "request-"}},
            "inputs": [{"kind": "text", "text": "Example", "config": {"html_output": {"embed_css": false}}}]
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let mut rest = UnifiedExtractRequest::from_request(request, &()).await.unwrap();
        let effective = rest.resolve_config(&operator, false).unwrap();
        let inputs = UnifiedExtractRequest::resolve_input_configs(rest.inputs, &effective, false).unwrap();
        let html = inputs[0].config.as_ref().unwrap().html_output.as_ref().unwrap();
        assert_eq!(html.theme, HtmlTheme::Dark);
        assert_eq!(html.class_prefix, "request-");
        assert!(!html.embed_css);
    }

    #[cfg(any(feature = "keywords-yake", feature = "keywords-rake"))]
    #[tokio::test]
    async fn should_hold_a_per_input_limit_to_the_server_value_when_the_request_drops_the_section() {
        let router = crate::api::router(
            crate::ExtractionConfig {
                keywords: Some(crate::keywords::KeywordConfig {
                    max_input_bytes: 40,
                    ..Default::default()
                }),
                use_cache: false,
                ..Default::default()
            },
            crate::ServerConfig::default(),
        )
        .expect("valid server configuration");
        let body = serde_json::json!({
            "config": {"keywords": null},
            "inputs": [{
                "kind": "text",
                "text": "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda omicron sigma",
                "config": {"keywords": {"max_input_bytes": 1_000_000}}
            }]
        });
        let request = Request::builder()
            .method("POST")
            .uri("/v2/extract")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();

        let response = router.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let output: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let warning = output["results"][0]["processing_warnings"]
            .as_array()
            .and_then(|warnings| {
                warnings
                    .iter()
                    .find(|warning| warning["source"] == "keyword_extraction")
            })
            .and_then(|warning| warning["message"].as_str());
        assert_eq!(
            warning
                .and_then(|message| message.split_once(';'))
                .map(|(limit, _)| limit),
            Some("Document exceeds keywords.max_input_bytes (40 bytes)"),
            "{output}"
        );
    }

    #[tokio::test]
    async fn should_merge_a_per_input_section_over_the_request_config() {
        let operator: crate::ExtractionConfig =
            serde_json::from_value(serde_json::json!({"chunking": {"max_size": 1024, "overlap": 100}})).unwrap();
        let body = serde_json::json!({
            "inputs": [{"kind": "text", "text": "Example", "config": {"chunking": {"overlap": 50}}}]
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let mut rest = UnifiedExtractRequest::from_request(request, &()).await.unwrap();
        let effective = rest.resolve_config(&operator, false).unwrap();

        let inputs = UnifiedExtractRequest::resolve_input_configs(rest.inputs, &effective, false).unwrap();

        let chunking = inputs[0].config.as_ref().unwrap().chunking.as_ref().unwrap();
        assert_eq!((chunking.max_size, chunking.overlap), (1024, 50));
    }

    #[tokio::test]
    async fn should_dispatch_mixed_layout_overrides_in_rest_batch() {
        use crate::batch_layout_probe::BatchLayoutProbe;

        const MIME: &str = "text/x-quarto";
        let _probe = BatchLayoutProbe::register(&[MIME]);
        for base_layout in [false, true] {
            let router = crate::api::router(
                crate::ExtractionConfig {
                    use_layout_for_markdown: base_layout,
                    use_cache: false,
                    ..Default::default()
                },
                crate::ServerConfig::default(),
            )
            .expect("valid server configuration");
            let body = serde_json::json!({
                "inputs": [
                    {"text": "first", "mime_type": MIME, "use_layout_for_markdown": true},
                    {"text": "second", "mime_type": MIME},
                    {"text": "third", "mime_type": MIME, "use_layout_for_markdown": false},
                ]
            });
            let request = Request::builder()
                .method("POST")
                .uri("/v2/extract")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();

            let response = router.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let output: ExtractionResult = serde_json::from_slice(&body).unwrap();
            BatchLayoutProbe::assert_output(&output, base_layout);
        }
    }

    #[tokio::test]
    async fn should_reject_non_boolean_layout_option_in_extract_batch() {
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"inputs":[{"text":"first","use_layout_for_markdown":"false"},{"text":"second"}]}"#,
            ))
            .unwrap();
        let error = UnifiedExtractRequest::from_request(request, &()).await.unwrap_err();

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn should_reject_request_level_llm_transport_config_without_leaking_value() {
        let secret_url = "http://169.254.169.254/latest/meta-data";
        let body = serde_json::json!({
            "inputs": [{"text": "safe input"}],
            "config": {"ocr": {"vlm_config": {"model": "openai/gpt-4o-mini", "base_url": secret_url}}}
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");

        let error = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect_err("caller transport config must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not set ocr.vlm_config.base_url"
        );
        assert!(
            !error.body.message.contains(secret_url),
            "rejection must not include caller-controlled values"
        );
    }

    #[tokio::test]
    async fn should_merge_extract_config_over_operator_and_keep_operator_limits() {
        let operator = crate::ExtractionConfig {
            use_cache: false,
            extraction_timeout_secs: 30,
            max_archive_depth: 1,
            ..Default::default()
        };
        let body = serde_json::json!({
            "inputs": [{"text": "safe input"}],
            "config": {"force_ocr": false, "extraction_timeout_secs": null, "max_archive_depth": 64}
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");
        let mut parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("request parses");

        let config = parsed
            .resolve_config(&operator, false)
            .expect("request config resolves");

        assert!(!config.use_cache, "unspecified fields come from the operator config");
        assert_eq!(config.extraction_timeout_secs, 30);
        assert_eq!(config.max_archive_depth, 1);
    }

    #[tokio::test]
    #[cfg(feature = "url-config-types")]
    async fn should_reject_request_level_crawl_egress_config_without_leaking_value() {
        let secret_proxy = "http://user:secret@proxy.internal:8080";
        let body = serde_json::json!({
            "inputs": [{"text": "safe input"}],
            "config": {"url": {"crawl": {"proxy": {"url": secret_proxy}}}}
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");

        let error = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect_err("caller crawl egress config must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config contains forbidden url.crawl setting: \
             invalid_config: untrusted caller may not set /proxy"
        );
        assert!(
            !error.body.message.contains(secret_proxy),
            "rejection must not include caller-controlled values"
        );
    }

    #[tokio::test]
    #[cfg(feature = "url-config-types")]
    async fn should_accept_safe_request_config_without_rejecting_materialized_crawl_defaults() {
        let body = serde_json::json!({
            "inputs": [{"text": "safe input"}],
            "config": {"url": {"crawl": {"max_depth": 2}}}
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");

        let mut parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("caller-owned crawl config must remain valid");
        let mut operator = crate::ExtractionConfig::default();
        operator.url.crawl.max_depth = Some(10);
        let config = parsed
            .resolve_config(&operator, false)
            .expect("caller-owned crawl config must resolve");

        assert_eq!(config.url.crawl.max_depth, Some(2));
    }

    #[tokio::test]
    #[cfg(feature = "url-config-types")]
    async fn should_apply_operator_crawl_egress_to_request_and_per_input_configs() {
        let body = serde_json::json!({
            "inputs": [{
                "text": "safe input",
                "config": {"url": {"crawl": {
                    "max_depth": 3,
                    "custom_headers": {"x-caller-input": "input-value"}
                }}}
            }],
            "config": {"url": {"crawl": {
                "max_depth": 7,
                "custom_headers": {"x-caller-request": "request-value"}
            }}}
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");
        let mut parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("caller-owned crawl config must parse");

        let mut operator = crate::ExtractionConfig::default();
        operator.url.crawl.ssrf.max_redirects = 1;
        operator.url.crawl.ssrf.scheme_allowlist = vec!["https".to_string()];
        operator.url.crawl.max_redirects = 2;
        operator.url.crawl.max_depth = Some(10);
        operator.url.crawl.proxy = Some(crawlberg::ProxyConfig {
            url: "http://operator-proxy.internal:8080".to_string(),
            username: Some("operator".to_string()),
            password: Some("operator-secret".to_string()),
        });
        // A build without the feature refuses an endpoint before the request is resolved. ~keep
        if cfg!(feature = "url-ingestion-browser") {
            operator.url.crawl.browser.endpoint = Some("ws://operator-browser.internal/devtools".to_string());
        }
        operator.url.crawl.browser.session_affinity = false;
        operator.url.crawl.document_output_dir = Some("/operator/documents".into());
        operator.url.crawl.warc_output = Some("/operator/archive.warc".into());

        let request_config = parsed
            .resolve_config(&operator, false)
            .expect("request config resolves");
        let inputs = UnifiedExtractRequest::resolve_input_configs(parsed.inputs, &request_config, false).unwrap();
        let input_config = inputs[0].config.as_ref().expect("per-input config is present");

        let request_crawl = &request_config.url.crawl;
        assert_operator_crawl_egress(request_crawl, &operator.url.crawl);
        assert_eq!(request_crawl.max_depth, Some(7));
        assert_eq!(
            request_crawl.custom_headers.get("x-caller-request").map(String::as_str),
            Some("request-value")
        );

        let input_crawl = &input_config.url.as_ref().expect("URL config is present").crawl;
        assert_operator_crawl_egress(input_crawl, &operator.url.crawl);
        assert_eq!(input_crawl.max_depth, Some(3));
        assert_eq!(
            input_crawl.custom_headers.get("x-caller-input").map(String::as_str),
            Some("input-value")
        );

        let resolved = request_config.with_file_overrides(input_config);
        assert_operator_crawl_egress(&resolved.url.crawl, &operator.url.crawl);
        assert_eq!(resolved.url.crawl.max_depth, Some(3));
        assert_eq!(
            resolved
                .url
                .crawl
                .custom_headers
                .get("x-caller-input")
                .map(String::as_str),
            Some("input-value")
        );
    }

    #[cfg(feature = "url-config-types")]
    fn assert_operator_crawl_egress(actual: &crawlberg::CrawlConfig, expected: &crawlberg::CrawlConfig) {
        assert_eq!(actual.ssrf.max_redirects, expected.ssrf.max_redirects);
        assert_eq!(actual.ssrf.scheme_allowlist, expected.ssrf.scheme_allowlist);
        assert_eq!(actual.max_redirects, expected.max_redirects);
        assert_eq!(
            actual.proxy.as_ref().map(|proxy| proxy.url.as_str()),
            expected.proxy.as_ref().map(|proxy| proxy.url.as_str())
        );
        assert!(actual.browser.endpoint.is_none());
        assert!(!actual.browser.session_affinity);
        assert_eq!(actual.document_output_dir, expected.document_output_dir);
        assert_eq!(actual.warc_output, expected.warc_output);
    }

    #[tokio::test]
    #[cfg(feature = "url-config-types")]
    async fn should_reject_crawl_egress_config_from_multipart_before_deserializing() {
        let secret_script = "fetch('https://example.invalid/?token=secret')";
        let config = serde_json::json!({
            "url": {"crawl": {"browser": {"eval_script": secret_script}}}
        });
        let request = multipart_request_with_field("crawlsecurityboundary", "config", &config.to_string());

        let error = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect_err("caller browser script must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config contains forbidden url.crawl setting: \
             invalid_config: untrusted caller may not set /browser/eval_script"
        );
        assert!(
            !error.body.message.contains(secret_script),
            "rejection must not include caller-controlled values"
        );
    }

    #[tokio::test]
    async fn should_reject_llm_transport_config_in_per_input_override() {
        let body = serde_json::json!({
            "inputs": [{
                "text": "safe input",
                "config": {"captioning": {"llm": {"model": "openai/gpt-4o-mini", "load_env": false}}}
            }]
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");

        let error = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect_err("per-input transport config must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not set captioning.llm.load_env"
        );
    }

    #[tokio::test]
    async fn should_reject_per_input_redaction_llm_transport_config_without_leaking_value() {
        let secret_url = "http://169.254.169.254/latest/meta-data";
        let body = serde_json::json!({
            "inputs": [{
                "text": "safe input",
                "config": {
                    "redaction": {
                        "ner": {"llm": {"model": "openai/gpt-4o-mini", "base_url": secret_url}}
                    }
                }
            }]
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");

        let error = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect_err("per-input redaction LLM transport config must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not set redaction.ner.llm.base_url"
        );
        assert!(
            !error.body.message.contains(secret_url),
            "rejection must not include caller-controlled values"
        );
    }

    #[test]
    fn should_reject_per_input_redaction_llm_stage_that_would_use_server_env_credentials() {
        let config = serde_json::json!({
            "redaction": {"ner": {"backend": "llm", "llm": {"model": "openai/gpt-4o-mini"}}}
        });

        let error = resolve_input_config(Some(config), &crate::ExtractionConfig::default(), false)
            .expect_err("a caller redaction LLM stage needs the operator's opt-in");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not use the server's \
             LLM credentials for redaction.ner.llm; the server operator must set \
             XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it"
        );
    }

    #[tokio::test]
    #[cfg(all(feature = "redaction", feature = "ner"))]
    async fn should_reject_request_level_redaction_llm_stage_that_would_use_server_env_credentials() {
        let body = serde_json::json!({
            "inputs": [{"text": "safe input"}],
            "config": {
                "redaction": {"ner": {"backend": "llm", "llm": {"model": "openai/gpt-4o-mini"}}}
            }
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");
        let mut parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("request parses");

        let error = parsed
            .resolve_config(&crate::ExtractionConfig::default(), false)
            .expect_err("a caller redaction LLM stage needs the operator's opt-in");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not use the server's \
             LLM credentials for redaction.ner.llm; the server operator must set \
             XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it"
        );
    }

    #[test]
    fn should_reject_per_input_llm_stage_that_would_use_server_env_credentials() {
        let config = serde_json::json!({"captioning": {"llm": {"model": "openai/gpt-4o-mini"}}});

        let error = resolve_input_config(Some(config), &crate::ExtractionConfig::default(), false)
            .expect_err("a caller LLM stage needs the operator's opt-in");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not use the server's \
             LLM credentials for captioning.llm; the server operator must set \
             XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it"
        );
    }

    #[tokio::test]
    async fn should_reject_request_level_llm_stage_that_would_use_server_env_credentials() {
        let body = serde_json::json!({
            "inputs": [{"text": "safe input"}],
            "config": {"ocr": {"vlm_config": {"model": "openai/gpt-4o-mini"}}}
        });
        let request = Request::builder()
            .method("POST")
            .uri("/extract")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body).expect("request body serializes")))
            .expect("valid request");
        let mut parsed = UnifiedExtractRequest::from_request(request, &())
            .await
            .expect("request parses");

        let error = parsed
            .resolve_config(&crate::ExtractionConfig::default(), false)
            .expect_err("a caller LLM stage needs the operator's opt-in");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not use the server's \
             LLM credentials for ocr.vlm_config; the server operator must set \
             XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1 to allow it"
        );
    }

    #[test]
    fn should_disable_nested_url_flags_for_remote_inputs_when_local_access_is_disabled() {
        let inputs = vec![ApiExtractInput::Uri {
            uri: "https://example.com/document.pdf".to_string(),
            mime_type: None,
            config: None,
            use_layout_for_markdown: None,
            pdf_page_limit: None,
        }];
        let mut config = crate::ExtractionConfig::default();
        config.url.allow_local_file_inputs = true;
        config.url.allow_file_uris = true;

        enforce_and_apply_api_uri_policy(&inputs, &mut config, false).expect("remote URI must remain allowed");

        assert!(!config.url.allow_local_file_inputs);
        assert!(!config.url.allow_file_uris);
    }

    #[test]
    fn should_reject_direct_local_uri_when_local_access_is_disabled() {
        let inputs = vec![ApiExtractInput::Uri {
            uri: "file:///etc/passwd".to_string(),
            mime_type: None,
            config: None,
            use_layout_for_markdown: None,
            pdf_page_limit: None,
        }];
        let mut config = crate::ExtractionConfig::default();

        let error =
            enforce_and_apply_api_uri_policy(&inputs, &mut config, false).expect_err("local URI must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_version_handler_returns_200() {
        let app = test_router();
        let response = app
            .oneshot(Request::builder().uri("/version").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json["version"].is_string());
        assert!(!json["version"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn should_omit_cache_directory_from_cache_stats_response() {
        let Json(stats) = cache_stats_handler().await.expect("cache stats are readable");

        let body = serde_json::to_value(&stats).expect("stats serialize");
        let fields = body.as_object().expect("stats are an object");
        assert!(!fields.contains_key("directory"), "{body}");
        assert!(fields.contains_key("total_files"), "{body}");
        let cache_dir = crate::cache_dir::resolve_cache_base();
        assert!(!body.to_string().contains(&*cache_dir.to_string_lossy()), "{body}");
    }

    #[test]
    fn should_omit_cache_directory_from_cache_clear_response() {
        // Runs the handler's body on a temporary directory: the handler itself clears the real
        // cache, and pointing XBERG_CACHE_DIR elsewhere would race every concurrent test. ~keep
        let cache_dir = tempfile::tempdir().expect("temporary cache directory");
        let extraction = cache_dir.path().join("extraction");
        std::fs::create_dir(&extraction).expect("extraction cache directory");
        std::fs::write(extraction.join("entry.msgpack"), b"entry").expect("cache entry");

        let Json(response) = clear_cache_at(cache_dir.path()).expect("the cache clears");

        let body = serde_json::to_value(&response).expect("response serializes");
        let fields = body.as_object().expect("response is an object");
        assert!(!fields.contains_key("directory"), "{body}");
        assert_eq!(body["removed_files"], 1, "{body}");
        assert!(
            !body.to_string().contains(&*cache_dir.path().to_string_lossy()),
            "{body}"
        );
    }

    #[tokio::test]
    async fn test_cache_manifest_handler_returns_200() {
        let app = test_router();
        let response = app
            .oneshot(Request::builder().uri("/cache/manifest").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);

        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json["xberg_version"].is_string());
        assert!(json["total_size_bytes"].is_number());
        assert!(json["model_count"].is_number());
        assert!(json["models"].is_array());
    }

    #[tokio::test]
    async fn cache_manifest_lists_the_model_registry() {
        let Json(response) = cache_manifest_handler().await;
        let registry = crate::models::manifest();

        assert_eq!(response.model_count, registry.len());
        assert_eq!(
            serde_json::to_value(&response.models).expect("response serializes"),
            serde_json::to_value(&registry).expect("registry serializes")
        );
    }

    #[tokio::test]
    async fn test_detect_handler_no_file_returns_400() {
        let app = test_router();

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/detect")
                    .header("content-type", "multipart/form-data; boundary=testboundary")
                    .body(Body::from("--testboundary--\r\n"))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn detect_refines_a_plain_text_upload_by_its_filename() {
        for (filename, expected) in [
            ("data.csv", "text/csv"),
            ("notes.md", "text/markdown"),
            ("notes", "text/plain"),
        ] {
            let request = format!(
                "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\r\na,b\n1,2\n\r\n--b--\r\n"
            );
            let response = Router::new()
                .route("/detect", post(detect_handler))
                .with_state(test_api_state(Arc::new(crate::api::jobs::JobStore::new())))
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/detect")
                        .header("content-type", "multipart/form-data; boundary=b")
                        .body(Body::from(request))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK, "{filename}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["mime_type"], expected, "{filename}");
        }
    }

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn detect_inspects_packages_within_the_configured_security_limits() {
        let package = crate::core::mime::docx_only_package_inspection_recognises();
        let mut request =
            b"--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"package\"\r\n\r\n".to_vec();
        request.extend_from_slice(&package);
        request.extend_from_slice(b"\r\n--b--\r\n");
        let one_file = crate::security::SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };

        for (security_limits, expected) in [
            (None, crate::core::mime::DOCX_MIME_TYPE),
            (Some(one_file), "application/zip"),
        ] {
            let mut state = test_api_state(Arc::new(crate::api::jobs::JobStore::new()));
            state.default_config = Arc::new(crate::ExtractionConfig {
                security_limits,
                ..Default::default()
            });
            let response = Router::new()
                .route("/detect", post(detect_handler))
                .with_state(state)
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/detect")
                        .header("content-type", "multipart/form-data; boundary=b")
                        .body(Body::from(request.clone()))
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["mime_type"], expected);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn warm_up_work_leaves_the_async_worker_free() {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let other_task = tokio::spawn(async move { release.send(()) });

        let outcome = run_blocking_warm(move || Ok(released.recv_timeout(std::time::Duration::from_secs(5)))).await;

        assert!(matches!(outcome, Ok(Ok(()))));
        other_task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_panic_in_warm_up_work_is_answered_without_its_message() {
        let outcome = run_blocking_warm::<()>(|| panic!("quoted document text")).await;

        let error = outcome.expect_err("a panic is an error");
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            serde_json::to_value(&error.body).expect("the error body serializes"),
            serde_json::json!({"code": "internal_panic", "message": "internal server error"})
        );
    }

    #[tokio::test]
    async fn test_cache_warm_handler_empty_request_is_accepted() {
        // An empty `{}` cache-warm request is VALID — it warms the default model set — so it
        // must be accepted, never rejected as a client error. Whether the live warm actually
        // succeeds is environment-dependent: `cache_warm_handler` calls `ensure_all_models`,
        // which reaches the network. This is a unit test of the request-handling contract,
        // not of download success, so it accepts either outcome of the warm itself:
        //   * 200 OK with a well-formed body when the models are reachable/cached, or
        //   * 502 Bad Gateway when the upstream model download is unavailable (offline CI).
        // Any other status — 400/422 (validation regression), 500 (panic), etc. — is a real
        // handler regression and fails the test. This keeps the test hermetic and
        // deterministic regardless of whether the runner can fetch models.
        let app = test_router();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/cache/warm")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();

        let status = response.status();
        assert!(
            status == StatusCode::OK || status == StatusCode::BAD_GATEWAY,
            "empty cache-warm request must be accepted (200), or fail only at the upstream \
             model download (502 Bad Gateway); got {status}"
        );

        if status == StatusCode::OK {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert!(json.get("cache_dir").is_none(), "{json}");
            assert!(json["downloaded"].is_array());
            assert!(json["already_cached"].is_array());
            let cache_dir = crate::cache_dir::resolve_cache_base();
            assert!(!json.to_string().contains(&*cache_dir.to_string_lossy()), "{json}");
        }
    }

    #[test]
    fn should_report_model_download_failures_without_server_paths() {
        let error = crate::error::XbergError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "cannot write 'C:\\Program Files\\x\\a.pdf'",
        ));

        let typed = download_error("Failed to download NER model 'gliner'", &error);
        assert_eq!(typed.status, StatusCode::BAD_GATEWAY);
        assert_eq!(
            typed.body.message,
            "Failed to download NER model 'gliner': IO error: permission denied"
        );

        let opaque = opaque_download_error(
            "Failed to download layout models",
            &"Model download failed: cannot write \"/srv/my docs/a.onnx\"",
        );
        assert_eq!(opaque.status, StatusCode::BAD_GATEWAY);
        assert_eq!(opaque.body.message, "Failed to download layout models");

        for message in [&typed.body.message, &opaque.body.message] {
            for fragment in ["Program", "Files", "a.pdf", "srv", "my docs", "a.onnx"] {
                assert!(!message.contains(fragment), "{fragment} survived in {message}");
            }
        }
    }

    #[test]
    fn should_omit_cache_directory_and_model_paths_from_cache_warm_response() {
        let response = WarmResponse {
            cache_dir: String::new(),
            downloaded: vec![ner_warm_label("gliner-small")],
            already_cached: vec!["layout (rtdetr, tatr)".to_string()],
        };

        assert_eq!(
            serde_json::to_value(&response).expect("response serializes"),
            serde_json::json!({
                "downloaded": ["ner gliner (gliner-small) (Hugging Face cache)"],
                "already_cached": ["layout (rtdetr, tatr)"]
            })
        );
    }

    #[tokio::test]
    async fn test_cache_warm_handler_empty_embedding_model_returns_400() {
        let app = test_router();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/cache/warm")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"embedding_model": ""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let error_msg = json["message"].as_str().unwrap_or("");
        assert!(
            error_msg.contains("must not be empty"),
            "Expected empty embedding_model validation error, got: {}",
            error_msg
        );
    }

    #[tokio::test]
    async fn test_cache_warm_handler_whitespace_embedding_model_returns_400() {
        let app = test_router();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/cache/warm")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"embedding_model": "   "}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn test_cache_warm_handler_empty_ner_model_returns_400() {
        let app = test_router();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/cache/warm")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"ner_model": ""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let error_msg = json["message"].as_str().unwrap_or("");
        assert!(
            error_msg.contains("ner_model") && error_msg.contains("must not be empty"),
            "Expected empty ner_model validation error, got: {}",
            error_msg
        );
    }

    #[cfg(not(feature = "ner-onnx"))]
    #[tokio::test]
    async fn test_cache_warm_handler_ner_request_without_feature_returns_400() {
        let app = test_router();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/cache/warm")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"ner": true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let error_msg = json["message"].as_str().unwrap_or("");
        assert!(
            error_msg.contains("ner-onnx"),
            "Expected missing ner-onnx validation error, got: {}",
            error_msg
        );
    }

    #[cfg(feature = "api")]
    #[test]
    fn resolve_job_timeout_secs_uses_server_default_when_the_config_sets_no_limit() {
        assert_eq!(resolve_job_timeout_secs(0, 600), 600);
        assert_eq!(resolve_job_timeout_secs(0, 120), 120);
    }

    #[cfg(feature = "api")]
    #[test]
    fn resolve_job_timeout_secs_lets_a_request_only_lower_the_server_value() {
        assert_eq!(resolve_job_timeout_secs(60, 600), 60);
        assert_eq!(resolve_job_timeout_secs(900, 600), 600);
        assert_eq!(resolve_job_timeout_secs(900, 0), 900);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn extraction_timeout_cancels_the_running_extraction_token() {
        let token = crate::cancellation::CancellationToken::new();

        let result = timeout_extraction(
            std::time::Duration::from_millis(1),
            Some(token.clone()),
            std::future::pending::<()>(),
        )
        .await;

        assert!(result.is_err(), "the pending extraction should time out");
        assert!(token.is_cancelled(), "the timeout must cancel the extraction token");
    }

    /// A one-page scan whose hidden layer holds only symbols. The page is small: the test is about
    /// the job timer, and a debug build takes seconds to render a full one.
    #[cfg(all(
        feature = "api",
        feature = "pdf",
        feature = "ocr",
        feature = "ocr-tesseract-bundled-eng"
    ))]
    fn symbol_layer_scan() -> Vec<u8> {
        use lopdf::{Dictionary, Document, Object, Stream, dictionary};

        let mut document = Document::with_version("1.4");
        let pages = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let raster = document.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8,
                "Width" => 200, "Height" => 100,
            },
            vec![0xA0; 200 * 100],
        ));
        let operators = "q 200 0 0 100 0 0 cm /Scan Do Q\n\
            BT /F1 8 Tf 3 Tr 1 0 0 1 10 80 Tm (? ?? ??? ???? ????? ?????? ??????? ????????) Tj ET\n";
        let content = document.add_object(Stream::new(Dictionary::new(), operators.as_bytes().to_vec()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => font },
                "XObject" => dictionary! { "Scan" => raster },
            },
            "Contents" => content,
        });
        let kids = vec![Object::Reference(page)];
        document.objects.insert(
            pages,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 1 }),
        );
        let root = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        document.trailer.set("Root", root);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).expect("serialize the scan");
        bytes
    }

    /// One job timer covers every document of a job. A slow first document must not turn the job
    /// into a failure, and the second one says that it was not read.
    #[cfg(all(
        feature = "api",
        feature = "pdf",
        feature = "ocr",
        feature = "ocr-tesseract-bundled-eng"
    ))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_first_document_leaves_the_second_its_text_layer_and_a_warning() {
        use crate::api::types::JobState;
        use crate::core::config::{ExtractInput, RenderAdmissionDecision, RenderAdmissionHook};
        use std::sync::atomic::{AtomicBool, Ordering};

        let store = Arc::new(crate::api::jobs::JobStore::with_execution_slots(None));
        let job_id = store.create_job().expect("capacity available");
        let token = store.cancellation_token(&job_id).expect("token registered");
        let slow = Arc::new(AtomicBool::new(true));
        let config = crate::core::config::ExtractionConfig {
            use_cache: false,
            extraction_timeout_secs: 5,
            // One document at a time. `max_threads` would also fix the thread budget of every later test.
            max_concurrent_extractions: Some(1),
            runtime: crate::core::config::ExtractionRuntime {
                cancel_token: Some(token.clone()),
                render_admission_hook: Some(RenderAdmissionHook::new(move |_| {
                    if slow.swap(false, Ordering::SeqCst) {
                        std::thread::sleep(std::time::Duration::from_secs(6));
                    }
                    RenderAdmissionDecision::Admit
                })),
                ..Default::default()
            },
            ..Default::default()
        };
        let inputs = vec![
            ExtractInput::from_bytes(symbol_layer_scan(), "application/pdf", None),
            ExtractInput::from_bytes(symbol_layer_scan(), "application/pdf", None),
        ];
        let work = async move {
            let batch = crate::extract_batch(inputs, &config)
                .await
                .map_err(|error| ApiError::from(error).body)?;
            let warned = batch
                .results
                .iter()
                .filter(|document| document.processing_warnings.iter().any(|w| w.source == "timeout"))
                .count();
            Ok(serde_json::json!({
                "errors": batch.errors.len(),
                "documents": batch.results.len(),
                "warned": warned,
            }))
        };

        settle_job(&store, &job_id, std::time::Duration::from_secs(5), Some(token), work).await;

        let status = store.get(&job_id).expect("the job exists");
        assert_eq!(status.state, JobState::Completed, "{:?}", status.error);
        let result = status.result_json().expect("a completed job has a result");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(result).expect("the result is JSON"),
            serde_json::json!({ "errors": 0, "documents": 2, "warned": 2 })
        );
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn timed_out_job_keeps_its_execution_slot_until_the_work_stops() {
        use crate::api::types::JobState;
        use std::sync::atomic::{AtomicBool, Ordering};

        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let store = Arc::new(crate::api::jobs::JobStore::with_execution_slots(Some(Arc::clone(
            &slots,
        ))));
        let job_id = store.create_job().expect("capacity available");
        let token = store.cancellation_token(&job_id).expect("token registered");
        let stopped = Arc::new(AtomicBool::new(false));

        let task = {
            let (store, job_id, token, stopped) =
                (Arc::clone(&store), job_id.clone(), token.clone(), Arc::clone(&stopped));
            tokio::spawn(async move {
                let _slot = store.acquire_execution_slot(&job_id).await.expect("slot free");
                let work_token = token.clone();
                let work = async move {
                    while !work_token.is_cancelled() {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    stopped.store(true, Ordering::SeqCst);
                    Err(crate::api::jobs::job_error(
                        ErrorCode::Cancelled,
                        "cancelled".to_string(),
                    ))
                };
                settle_job(&store, &job_id, std::time::Duration::from_millis(20), Some(token), work).await;
            })
        };

        let deadline = web_time::Instant::now() + std::time::Duration::from_secs(5);
        while store.get(&job_id).is_none_or(|s| s.state != JobState::Failed) {
            assert!(web_time::Instant::now() < deadline, "the job never failed on timeout");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(!stopped.load(Ordering::SeqCst), "the work must still be running");
        assert_eq!(
            slots.available_permits(),
            0,
            "the slot must stay held while the work runs"
        );

        task.await.expect("the job task finishes");
        assert_eq!(
            store.get(&job_id).expect("the job exists").error_code,
            Some(ErrorCode::Timeout)
        );
        assert!(stopped.load(Ordering::SeqCst));
        assert_eq!(slots.available_permits(), 1, "the slot returns once the work stops");
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_returns_job_id() {
        let app = test_router();
        let boundary = "testboundary123";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"test.txt\"\r\nContent-Type: text/plain\r\n\r\nhello world\r\n--{boundary}--\r\n",
            boundary = boundary
        );

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/extract-async")
                    .header("content-type", format!("multipart/form-data; boundary={}", boundary))
                    .body(Body::from(body))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(
            response.status(),
            StatusCode::ACCEPTED,
            "expected HTTP 202 Accepted from POST /extract-async"
        );

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let resp: AsyncJobResponse = serde_json::from_slice(&bytes).expect("response parses as AsyncJobResponse");
        assert!(!resp.job_id.is_empty(), "job_id must be non-empty");
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_rejects_local_uri_before_admission() {
        use crate::api::jobs::{JobStore, MAX_ACTIVE_JOBS};

        for active_count in [0, MAX_ACTIVE_JOBS] {
            let job_store = Arc::new(JobStore::new());
            for _ in 0..active_count {
                job_store.create_job().expect("slot available");
            }
            let app = test_router_with_store(Arc::clone(&job_store));
            let body = serde_json::json!({"inputs": [{"uri": "file:///local-document.pdf"}]});

            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/extract-async")
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .expect("valid request"),
                )
                .await
                .expect("handler responded");

            let expected = if active_count == MAX_ACTIVE_JOBS {
                StatusCode::TOO_MANY_REQUESTS
            } else {
                StatusCode::BAD_REQUEST
            };
            assert_eq!(response.status(), expected, "active jobs: {active_count}");
            assert_eq!(job_store.active_count(), active_count);
        }
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_returns_429_at_active_job_limit() {
        let job_store = std::sync::Arc::new(crate::api::jobs::JobStore::new());
        for _ in 0..crate::api::jobs::MAX_ACTIVE_JOBS {
            job_store.create_job().expect("slot available");
        }
        let app = test_router_with_store(std::sync::Arc::clone(&job_store));
        let body = serde_json::json!({"inputs": [{"kind": "text", "text": "Example", "config": {"force_ocr": false}}]});

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/extract-async")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(job_store.active_count(), crate::api::jobs::MAX_ACTIVE_JOBS);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn should_refuse_async_jobs_beyond_the_queued_byte_budget() {
        use crate::api::jobs::{JobStore, now_rfc3339};

        let slots = Arc::new(tokio::sync::Semaphore::new(0));
        let job_store = Arc::new(JobStore::with_execution_slots(Some(slots)).with_max_queued_bytes(Some(10)));
        let app = test_router_with_store(Arc::clone(&job_store));
        let submit = |body: &'static str, content_length: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder()
                    .method("POST")
                    .uri("/extract-async")
                    .header("content-type", "application/json");
                if let Some(length) = content_length {
                    request = request.header("content-length", length);
                }
                app.oneshot(request.body(Body::from(body)).expect("valid request"))
                    .await
                    .expect("handler responded")
            }
        };
        const SIX_BYTES: &str = r#"{"inputs":[{"kind":"text","text":"abcdef","mime_type":"text/plain"}]}"#;

        let accepted = submit(SIX_BYTES, None).await;
        assert_eq!(accepted.status(), StatusCode::ACCEPTED);
        let body = axum::body::to_bytes(accepted.into_body(), 1024).await.unwrap();
        let job_id = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["job_id"]
            .as_str()
            .unwrap()
            .to_string();

        assert_eq!(submit(SIX_BYTES, None).await.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(job_store.active_count(), 1);
        assert_eq!(
            submit("{not json", Some("9")).await.status(),
            StatusCode::TOO_MANY_REQUESTS,
            "a declared length over the budget is refused before the body is parsed"
        );

        job_store.cancel(&job_id, now_rfc3339());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !job_store.has_byte_room(10) || job_store.queued_bytes() != 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a finished job must return its bytes");
        assert_eq!(submit(SIX_BYTES, None).await.status(), StatusCode::ACCEPTED);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn should_return_429_for_a_full_job_store_before_parsing_the_body() {
        let job_store = Arc::new(crate::api::jobs::JobStore::new());
        for _ in 0..crate::api::jobs::MAX_ACTIVE_JOBS {
            job_store.create_job().expect("slot available");
        }
        let app = test_router_with_store(Arc::clone(&job_store));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/extract-async")
                    .header("content-type", "application/json")
                    .body(Body::from("{not json"))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn should_reject_saturated_async_upload_before_converting_its_bytes() {
        use crate::api::jobs::{JobStore, MAX_ACTIVE_JOBS, now_rfc3339};

        struct Upload {
            job_store: Arc<JobStore>,
            job_id: String,
        }

        impl AsRef<[u8]> for Upload {
            fn as_ref(&self) -> &[u8] {
                b"Example"
            }
        }

        impl Drop for Upload {
            fn drop(&mut self) {
                self.job_store.cancel(&self.job_id, now_rfc3339());
            }
        }

        let job_store = Arc::new(JobStore::new());
        for _ in 1..MAX_ACTIVE_JOBS {
            job_store.create_job().expect("slot available");
        }
        // Copying these bytes into a core input drops the owner and frees a slot. ~keep
        let data = Bytes::from_owner(Upload {
            job_store: Arc::clone(&job_store),
            job_id: job_store.create_job().expect("last slot available"),
        });
        assert_eq!(job_store.active_count(), MAX_ACTIVE_JOBS);

        let request = UnifiedExtractRequest {
            inputs: vec![ApiExtractInput::Bytes {
                data,
                mime_type: "text/plain".into(),
                file_name: Some("example.txt".into()),
                config: None,
                use_layout_for_markdown: None,
                pdf_page_limit: None,
            }],
            config: None,
            output_format: None,
            pdf_passwords: Vec::new(),
            use_toon: false,
            include_image_data: false,
        };
        let error = extract_async_handler(State(test_api_state(Arc::clone(&job_store))), JobCapacity, request)
            .await
            .expect_err("admission must see the upload owner still holding the last slot");

        assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(job_store.active_count(), MAX_ACTIVE_JOBS - 1);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_rejects_invalid_per_input_config_before_admission() {
        use crate::api::jobs::{JobStore, MAX_ACTIVE_JOBS};

        for active_count in [0, MAX_ACTIVE_JOBS] {
            let job_store = Arc::new(JobStore::new());
            for _ in 0..active_count {
                job_store.create_job().expect("slot available");
            }
            let app = test_router_with_store(Arc::clone(&job_store));
            let body = serde_json::json!({
                "inputs": [{"kind": "text", "text": "Example", "config": {"force_ocr": "invalid"}}]
            });
            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/extract-async")
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .expect("valid request"),
                )
                .await
                .expect("handler responded");

            if active_count == MAX_ACTIVE_JOBS {
                assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
                assert_eq!(job_store.active_count(), active_count);
                continue;
            }
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let error: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert!(
                error["message"]
                    .as_str()
                    .expect("error message")
                    .contains("Invalid per-input configuration")
            );
            assert_eq!(job_store.active_count(), active_count);
        }
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_job_abort_guard_fails_job_when_task_panics() {
        use crate::api::types::JobState;

        let job_store = std::sync::Arc::new(crate::api::jobs::JobStore::new());
        let job_id = job_store.create_job().expect("slot available");
        let guard = JobAbortGuard {
            store: std::sync::Arc::clone(&job_store),
            job_id: job_id.clone(),
            _input_bytes: job_store.reserve_bytes(0).expect("zero bytes always fit"),
        };

        let task = tokio::spawn(async move {
            let _guard = guard;
            panic!("extractor crashed");
        });
        assert!(task.await.is_err());

        assert_eq!(job_store.get(&job_id).unwrap().state, JobState::Failed);
        assert_eq!(job_store.active_count(), 0);
    }

    /// Dropping a task while blocking extraction is held must signal the job's token and
    /// only then show the job as `Failed` with its slot free. An observer thread reads the
    /// store in a tight loop and checks the token the moment it sees `Failed`.
    #[cfg(feature = "api")]
    #[test]
    fn test_dropped_task_cancels_token_before_job_fails() {
        use crate::api::types::JobState;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        use web_time::Instant;

        for run in 0..100 {
            let job_store = std::sync::Arc::new(crate::api::jobs::JobStore::new());
            let job_id = job_store.create_job().expect("slot available");
            let token = job_store
                .cancellation_token(&job_id)
                .expect("token registered on create");
            let guard = JobAbortGuard {
                store: std::sync::Arc::clone(&job_store),
                job_id: job_id.clone(),
                _input_bytes: job_store.reserve_bytes(0).expect("zero bytes always fit"),
            };

            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("runtime builds");
            runtime.spawn(async move {
                let _guard = guard;
                std::future::pending::<()>().await;
            });
            runtime.block_on(tokio::task::yield_now());

            // Blocking work that only stops when its token fires; it outlives the task.
            let work_token = token.clone();
            let work_started = std::sync::Arc::new(AtomicBool::new(false));
            let work_started_flag = std::sync::Arc::clone(&work_started);
            let work = std::thread::spawn(move || {
                work_started_flag.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(5);
                while !work_token.is_cancelled() {
                    if Instant::now() > deadline {
                        return false;
                    }
                    std::thread::yield_now();
                }
                true
            });
            while !work_started.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }

            let observer_store = std::sync::Arc::clone(&job_store);
            let observer_id = job_id.clone();
            let observer_token = token.clone();
            let observer = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if observer_store
                        .get(&observer_id)
                        .is_some_and(|s| s.state == JobState::Failed)
                    {
                        return Some(observer_token.is_cancelled());
                    }
                    if Instant::now() > deadline {
                        return None;
                    }
                }
            });

            drop(runtime);

            assert!(
                work.join().unwrap(),
                "run {run}: blocking work never saw its token fire"
            );
            assert_eq!(
                observer.join().unwrap(),
                Some(true),
                "run {run}: the job showed Failed before its token was cancelled"
            );
            assert_eq!(job_store.get(&job_id).unwrap().state, JobState::Failed);
            assert_eq!(job_store.active_count(), 0, "run {run}: the slot was not released");
        }
    }

    /// A task dropped before its first poll (runtime shutdown right after the
    /// submission) must still release the job's slot, which is why the guard is
    /// built before the future is spawned.
    #[cfg(feature = "api")]
    #[test]
    fn test_extract_async_task_dropped_before_first_poll_fails_job() {
        use crate::api::types::JobState;

        let job_store = std::sync::Arc::new(crate::api::jobs::JobStore::new());
        let app = test_router_with_store(std::sync::Arc::clone(&job_store));
        let body = serde_json::json!({"inputs": [{"uri": "https://example.com/doc.pdf"}]});

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds");
        let job_id = runtime.block_on(async {
            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/extract-async")
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .expect("valid request"),
                )
                .await
                .expect("handler responded");
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body bytes readable");
            serde_json::from_slice::<AsyncJobResponse>(&bytes)
                .expect("response parses")
                .job_id
        });

        // The task was spawned but never polled: it has not moved the job to Running. ~keep
        assert_eq!(job_store.get(&job_id).unwrap().state, JobState::Pending);
        drop(runtime);

        assert_eq!(job_store.get(&job_id).unwrap().state, JobState::Failed);
        assert_eq!(job_store.active_count(), 0);
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_job_status_not_found() {
        let app = test_router();

        let response = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/jobs/does-not-exist")
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "expected HTTP 404 for unknown job ID"
        );
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_cancel_job_not_found() {
        let app = test_router();

        let response = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/jobs/does-not-exist")
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "expected HTTP 404 for unknown job ID"
        );
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_cancel_job_immediately_after_submission() {
        use crate::api::types::{JobState, JobStatus};
        use tower::Service;

        let mut app = test_router();
        let boundary = "cancelboundary000";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"test.txt\"\r\nContent-Type: text/plain\r\n\r\nhello world\r\n--{boundary}--\r\n",
            boundary = boundary
        );

        let post_req: Request<Body> = Request::builder()
            .method("POST")
            .uri("/extract-async")
            .header("content-type", format!("multipart/form-data; boundary={}", boundary))
            .body(Body::from(body))
            .expect("valid request");
        let post_response = tower::ServiceExt::<Request<Body>>::ready(&mut app)
            .await
            .expect("service ready")
            .call(post_req)
            .await
            .expect("POST handler responded");
        let post_bytes = axum::body::to_bytes(post_response.into_body(), usize::MAX)
            .await
            .expect("POST body bytes readable");
        let async_resp: AsyncJobResponse =
            serde_json::from_slice(&post_bytes).expect("POST response parses as AsyncJobResponse");
        let job_id = async_resp.job_id;

        let delete_req: Request<Body> = Request::builder()
            .method("DELETE")
            .uri(format!("/jobs/{}", job_id))
            .body(Body::empty())
            .expect("valid request");
        let delete_response = tower::ServiceExt::<Request<Body>>::ready(&mut app)
            .await
            .expect("service ready")
            .call(delete_req)
            .await
            .expect("DELETE handler responded");

        assert_eq!(
            delete_response.status(),
            StatusCode::OK,
            "expected HTTP 200 when cancelling a job that has not yet reached a terminal state"
        );
        let delete_bytes = axum::body::to_bytes(delete_response.into_body(), usize::MAX)
            .await
            .expect("DELETE body bytes readable");
        let status: JobStatus = serde_json::from_slice(&delete_bytes).expect("response is JobStatus");
        assert_eq!(status.job_id, job_id);
        assert_eq!(status.state, JobState::Cancelled);
    }

    /// A multipart upload of the probe's content, posted to `uri`.
    fn probe_request(uri: &str, probe: &crate::cancellation::probe::Probe) -> Request<Body> {
        let mut request = multipart_file_request(
            "probeboundary",
            "probe.txt",
            "text/plain",
            probe.content().as_bytes(),
            None,
        );
        *request.uri_mut() = uri.parse().expect("valid uri");
        request
    }

    const PROBE_CHILD_ROOT: &str = "XBERG_API_HANDLERS_PROBE_CHILD";

    fn run_probe_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, PROBE_CHILD_ROOT, child, |_| {});
    }

    fn in_probe_child() -> bool {
        crate::utils::test_support::child_test_root(PROBE_CHILD_ROOT).is_some()
    }

    #[cfg(feature = "api")]
    #[test]
    fn dropping_a_sync_request_cancels_its_extraction() {
        run_probe_child("dropping_a_sync_request_cancels_its_extraction_child");
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    #[ignore = "run in an isolated subprocess by dropping_a_sync_request_cancels_its_extraction"]
    async fn dropping_a_sync_request_cancels_its_extraction_child() {
        if !in_probe_child() {
            return;
        }
        let mut probe = crate::cancellation::probe::Probe::register("api-sync");
        let router = Router::new()
            .route("/extract", post(extract_handler))
            .with_state(test_api_state(Arc::new(crate::api::jobs::JobStore::new())));
        let request = tokio::spawn(router.oneshot(probe_request("/extract", &probe)));
        let token = probe.token().await;
        assert!(!token.is_cancelled());

        request.abort();

        crate::cancellation::probe::assert_cancelled(&token).await;
    }

    #[cfg(feature = "api")]
    #[test]
    fn deleting_an_async_job_cancels_its_extraction() {
        run_probe_child("deleting_an_async_job_cancels_its_extraction_child");
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    #[ignore = "run in an isolated subprocess by deleting_an_async_job_cancels_its_extraction"]
    async fn deleting_an_async_job_cancels_its_extraction_child() {
        if !in_probe_child() {
            return;
        }
        let mut probe = crate::cancellation::probe::Probe::register("api-job");
        let router = test_router();
        let response = router
            .clone()
            .oneshot(probe_request("/extract-async", &probe))
            .await
            .expect("POST handler responded");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("POST body bytes readable");
        let job: AsyncJobResponse = serde_json::from_slice(&bytes).expect("POST response parses");
        let token = probe.token().await;
        assert!(!token.is_cancelled());

        let delete = Request::builder()
            .method("DELETE")
            .uri(format!("/jobs/{}", job.job_id))
            .body(Body::empty())
            .expect("valid request");
        router.oneshot(delete).await.expect("DELETE handler responded");

        crate::cancellation::probe::assert_cancelled(&token).await;
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_cancel_job_conflict_after_completion() {
        use crate::api::types::{JobState, JobStatus};
        use tower::Service;

        let mut app = test_router();
        let boundary = "conflictboundary111";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"test.txt\"\r\nContent-Type: text/plain\r\n\r\nhello world\r\n--{boundary}--\r\n",
            boundary = boundary
        );

        let post_req: Request<Body> = Request::builder()
            .method("POST")
            .uri("/extract-async")
            .header("content-type", format!("multipart/form-data; boundary={}", boundary))
            .body(Body::from(body))
            .expect("valid request");
        let post_response = tower::ServiceExt::<Request<Body>>::ready(&mut app)
            .await
            .expect("service ready")
            .call(post_req)
            .await
            .expect("POST handler responded");
        let post_bytes = axum::body::to_bytes(post_response.into_body(), usize::MAX)
            .await
            .expect("POST body bytes readable");
        let async_resp: AsyncJobResponse =
            serde_json::from_slice(&post_bytes).expect("POST response parses as AsyncJobResponse");
        let job_id = async_resp.job_id;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let poll_req: Request<Body> = Request::builder()
                .method("GET")
                .uri(format!("/jobs/{}", job_id))
                .body(Body::empty())
                .expect("valid request");
            let resp = tower::ServiceExt::<Request<Body>>::ready(&mut app)
                .await
                .expect("service ready")
                .call(poll_req)
                .await
                .expect("GET responded");
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .expect("body readable");
            let status: JobStatus = serde_json::from_slice(&bytes).expect("response is JobStatus");
            if matches!(status.state, JobState::Completed | JobState::Failed) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job did not reach terminal state within 2s"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        let delete_req: Request<Body> = Request::builder()
            .method("DELETE")
            .uri(format!("/jobs/{}", job_id))
            .body(Body::empty())
            .expect("valid request");
        let delete_response = tower::ServiceExt::<Request<Body>>::ready(&mut app)
            .await
            .expect("service ready")
            .call(delete_req)
            .await
            .expect("DELETE handler responded");

        assert_eq!(
            delete_response.status(),
            StatusCode::CONFLICT,
            "expected HTTP 409 when cancelling a job that already completed"
        );
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_then_poll_job_id() {
        use crate::api::types::{JobState, JobStatus};
        use tower::Service;

        let mut app = test_router();
        let boundary = "pollboundary456";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"hello.txt\"\r\nContent-Type: text/plain\r\n\r\nhello world\r\n--{boundary}--\r\n",
            boundary = boundary
        );

        let post_req: Request<Body> = Request::builder()
            .method("POST")
            .uri("/extract-async")
            .header("content-type", format!("multipart/form-data; boundary={}", boundary))
            .body(Body::from(body))
            .expect("valid request");
        let post_response = tower::ServiceExt::<Request<Body>>::ready(&mut app)
            .await
            .expect("service ready")
            .call(post_req)
            .await
            .expect("POST handler responded");

        assert_eq!(
            post_response.status(),
            StatusCode::ACCEPTED,
            "expected HTTP 202 from POST /extract-async"
        );

        let post_bytes = axum::body::to_bytes(post_response.into_body(), usize::MAX)
            .await
            .expect("POST body bytes readable");
        let async_resp: AsyncJobResponse =
            serde_json::from_slice(&post_bytes).expect("POST response parses as AsyncJobResponse");
        let job_id = async_resp.job_id;
        assert!(!job_id.is_empty(), "job_id from POST must be non-empty");

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let final_status = loop {
            let poll_req: Request<Body> = Request::builder()
                .method("GET")
                .uri(format!("/jobs/{}", job_id))
                .body(Body::empty())
                .expect("valid request");
            let resp = tower::ServiceExt::<Request<Body>>::ready(&mut app)
                .await
                .expect("service ready")
                .call(poll_req)
                .await
                .expect("GET responded");
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "expected HTTP 200 from GET /jobs/{{job_id}}"
            );
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .expect("body readable");
            let status: JobStatus = serde_json::from_slice(&bytes).expect("response is JobStatus");
            if matches!(status.state, JobState::Completed | JobState::Failed) {
                break status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job did not reach terminal state within 2s"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };

        assert_eq!(
            final_status.job_id, job_id,
            "JobStatus.job_id must match the submitted job_id"
        );
        assert_eq!(
            final_status.state,
            JobState::Completed,
            "job must complete successfully"
        );
        assert!(
            final_status.result.is_some(),
            "completed job must carry an extraction result"
        );
    }

    /// Submission returns 202 at once while every job execution slot is held; the job stays
    /// `Pending` until a slot frees, then completes.
    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_job_waits_for_a_free_extraction_slot() {
        use crate::api::types::JobState;

        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let job_store = Arc::new(crate::api::jobs::JobStore::with_execution_slots(Some(Arc::clone(
            &slots,
        ))));
        let app = test_router_with_store(Arc::clone(&job_store));
        let running_job = Arc::clone(&slots).acquire_owned().await.expect("semaphore open");
        let body = serde_json::json!({"inputs": [{"kind": "text", "text": "Example"}]});

        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/extract-async")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("valid request"),
            ),
        )
        .await
        .expect("submission must not wait for an execution slot")
        .expect("handler responded");
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let job_id = serde_json::from_slice::<AsyncJobResponse>(&bytes)
            .expect("response parses")
            .job_id;

        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            job_store.get(&job_id).unwrap().state,
            JobState::Pending,
            "the job must not run while the only slot is held"
        );

        drop(running_job);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let state = job_store.get(&job_id).unwrap().state.clone();
            // The task drops its slot just after it publishes `Completed`. ~keep
            if state == JobState::Completed && slots.available_permits() == 1 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job did not complete and release its slot: {state:?}, {} free",
                slots.available_permits()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    #[cfg(feature = "api")]
    #[tokio::test]
    async fn test_extract_async_bad_file_fails() {
        use crate::api::types::{JobState, JobStatus};
        use tower::Service;

        let mut app = test_router();
        let boundary = "badboundary789";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"bad.xyz\"\r\nContent-Type: application/x-unsupported-format\r\n\r\ngarbage\r\n--{boundary}--\r\n",
            boundary = boundary
        );

        let post_req: Request<Body> = Request::builder()
            .method("POST")
            .uri("/extract-async")
            .header("content-type", format!("multipart/form-data; boundary={}", boundary))
            .body(Body::from(body))
            .expect("valid request");
        let post_response = tower::ServiceExt::<Request<Body>>::ready(&mut app)
            .await
            .expect("service ready")
            .call(post_req)
            .await
            .expect("POST handler responded");

        assert_eq!(post_response.status(), StatusCode::ACCEPTED);

        let post_bytes = axum::body::to_bytes(post_response.into_body(), usize::MAX)
            .await
            .expect("body readable");
        let async_resp: AsyncJobResponse = serde_json::from_slice(&post_bytes).expect("parses as AsyncJobResponse");
        let job_id = async_resp.job_id;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let final_status = loop {
            let poll_req: Request<Body> = Request::builder()
                .method("GET")
                .uri(format!("/jobs/{}", job_id))
                .body(Body::empty())
                .expect("valid request");
            let resp = tower::ServiceExt::<Request<Body>>::ready(&mut app)
                .await
                .expect("service ready")
                .call(poll_req)
                .await
                .expect("GET responded");
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .expect("body readable");
            let status: JobStatus = serde_json::from_slice(&bytes).expect("response is JobStatus");
            if matches!(status.state, JobState::Completed | JobState::Failed) {
                break status;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job did not reach terminal state within 2s"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };

        assert_eq!(
            final_status.state,
            JobState::Completed,
            "unsupported-format input is reported in the result envelope, not as a job failure"
        );
        let result = final_status
            .result
            .expect("completed job must carry an extraction result");
        let errors = result
            .get("errors")
            .and_then(|value| value.as_array())
            .expect("result envelope must contain an errors array");
        assert!(
            !errors.is_empty(),
            "unsupported-format input must be reported as a per-input error"
        );
    }
}

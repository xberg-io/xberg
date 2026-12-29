//! OpenWebUI compatibility handlers.
//!
//! Provides endpoints compatible with OpenWebUI's Content Extraction Engine:
//!
//! - `PUT /process` — "External" engine: raw binary body, returns `{page_content, metadata}`
//! - `POST /v1/convert/file` — "Docling" engine: multipart form-data, returns `{document: {md_content}, status}`
//! - `POST /v1/convert/file/async`, `GET /v1/status/poll/{task_id}`, `GET /v1/result/{task_id}`
//!   — Docling Serve async convert flow used by Open WebUI v0.13.5+

use std::{sync::Arc, time::Duration};

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::core::config::request_security::is_config_field;
use crate::service::remote::RemotePolicy;

use super::{
    error::{ApiError, MultipartApi},
    handlers::{
        JobAbortGuard, JobCapacity, queued_bytes_error, resolve_job_timeout_secs, settle_job, too_many_jobs_error,
    },
    jobs::job_error,
    multipart::MaxFieldBytes,
    types::{
        ApiState, DoclingCompatDocument, DoclingCompatError, DoclingCompatResponse, DoclingTaskStatusResponse,
        ErrorCode, JobState, OpenWebDocumentMetadata, OpenWebDocumentResponse,
    },
};

fn openweb_config(
    operator: &crate::core::config::ExtractionConfig,
    config_json: Option<&str>,
    allow_caller_llm_env_credentials: bool,
) -> Result<crate::core::config::ExtractionConfig, ApiError> {
    let validation_error = |message| ApiError::validation(crate::error::XbergError::validation(message));
    let caller = config_json
        .map(serde_json::from_str::<serde_json::Value>)
        .transpose()
        .map_err(|error| validation_error(format!("Failed to parse override JSON: {error}")))?;
    RemotePolicy::http(false, allow_caller_llm_env_credentials)
        .resolve_request(operator, caller.as_ref())
        .map_err(ApiError::caller_config)
}

async fn resolve_openweb_bytes(
    data: Bytes,
    mime_type: String,
    filename: Option<String>,
    config: &crate::core::config::ExtractionConfig,
) -> Result<(Bytes, String), ApiError> {
    let limits = config.security_limits.clone().unwrap_or_default();
    crate::core::mime::resolve_owned_bytes_mime(data, filename, Some(mime_type), config.mime_detection_policy, limits)
        .await
        .map_err(ApiError::from)
}

/// Run one uploaded document through the engine, as `/extract` does.
async fn extract_document(
    data: Bytes,
    mime_type: String,
    #[cfg_attr(not(feature = "url-ingestion"), allow(unused_mut))] mut config: crate::core::config::ExtractionConfig,
    options: crate::cancellation::ExtractOptions,
) -> crate::Result<crate::types::ExtractedDocument> {
    // These routes answer with one document, so anything fetched for its links would be discarded.
    #[cfg(feature = "url-ingestion")]
    {
        config.url.crawl.follow_document_urls = false;
    }
    let input = crate::ExtractInput::from_bytes(data, mime_type, None);
    let output = crate::extract_with_options(input, &config, &options).await?;
    output
        .results
        .into_iter()
        .next()
        .ok_or_else(|| crate::XbergError::Other("extraction returned no document".to_string()))
}

/// OpenWebUI "External" engine handler.
///
/// PUT /process
///
/// Accepts raw binary file content in the request body.
/// Uses `Content-Type` header for MIME type and `X-Filename` header for the filename.
///
/// Returns a JSON document matching OpenWebUI's external document loader contract.
#[utoipa::path(
    put,
    path = "/process",
    tag = "openweb",
    request_body(content_type = "application/octet-stream", content = Vec<u8>),
    responses(
        (status = 200, description = "Document extracted", body = OpenWebDocumentResponse),
        (status = 400, description = "Bad request", body = crate::api::types::ErrorResponse),
        (status = 422, description = "Unprocessable entity - the document could not be parsed or was refused by a security limit", body = crate::api::types::ErrorResponse),
        (status = 499, description = "Client closed request - the extraction was cancelled", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
        (status = 501, description = "Not implemented - a required optional dependency is missing", body = crate::api::types::ErrorResponse),
        (status = 503, description = "Server busy - every request admission slot was busy at the request deadline", body = crate::api::types::ErrorResponse),
        (status = 504, description = "Gateway timeout - the extraction exceeded its time limit or the request exceeded its deadline, including while waiting for a document slot", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(
    feature = "otel",
    tracing::instrument(name = "api.openweb_process", skip(state, headers, permit, body))
)]
pub(crate) async fn openweb_external_handler(
    State(state): State<ApiState>,
    headers: HeaderMap,
    permit: Option<axum::Extension<super::admission::AdmissionPermit>>,
    body: Bytes,
) -> Result<Json<OpenWebDocumentResponse>, ApiError> {
    if body.is_empty() {
        return Err(ApiError::validation(crate::error::XbergError::validation(
            "Empty request body — upload a file as the raw request body",
        )));
    }

    let mime_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or(v).trim())
        .unwrap_or(crate::core::mime::OCTET_STREAM_MIME_TYPE)
        .to_string();

    let filename_hint = headers
        .get("X-Filename")
        .and_then(|v| v.to_str().ok())
        .map(|v| urlencoding::decode(v).unwrap_or_else(|_| v.into()).into_owned());
    let filename = filename_hint.clone().unwrap_or_else(|| "unknown".to_string());

    // Honor the server's user config as the base, then merge the per-request config
    // supplied via the `X-Config` header (JSON) — same capability as `/v2/extract`.
    let config_json = headers.get("X-Config").and_then(|value| value.to_str().ok());
    let config = openweb_config(
        &state.default_config,
        config_json,
        state.allow_caller_llm_env_credentials,
    )?;
    let (data, mime_type) = resolve_openweb_bytes(body, mime_type, filename_hint, &config).await?;
    let cancel_on_drop = crate::cancellation::CancelOnDrop::new();
    let extraction = extract_document(data, mime_type, config, cancel_on_drop.options());
    let result =
        super::admission::run_holding_admission(permit.map(|axum::Extension(permit)| permit), extraction).await??;
    cancel_on_drop.disarm();

    Ok(Json(OpenWebDocumentResponse {
        page_content: result.content,
        metadata: OpenWebDocumentMetadata { source: filename },
    }))
}

/// Parsed Docling convert request ready for extraction.
struct PreparedDoclingRequest {
    data: Bytes,
    mime_type: String,
    config: crate::core::config::ExtractionConfig,
}

/// Multipart form shared by the synchronous and asynchronous Docling routes.
/// Additional named extraction settings are also accepted as form fields.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)]
pub(crate) struct DoclingMultipartForm {
    /// Document to convert, also accepted as `files`.
    #[schema(value_type = Option<String>, format = Binary, nullable = false)]
    file: Option<Vec<u8>>,
    /// Document to convert, also accepted as `file`.
    #[schema(value_type = Option<String>, format = Binary, nullable = false)]
    files: Option<Vec<u8>>,
    /// JSON extraction settings.
    config: Option<String>,
    /// Alternative name for the JSON extraction settings.
    parameters: Option<String>,
}

/// Parse a Docling multipart request, resolve the file MIME type and merge its config.
async fn prepare_docling_request(
    state: &ApiState,
    limit: Option<axum::Extension<MaxFieldBytes>>,
    multipart: axum::extract::Multipart,
) -> Result<PreparedDoclingRequest, ApiError> {
    let limit = limit.map(|axum::Extension(limit)| limit).unwrap_or_default();
    let DoclingFormParts { file_data, config_json } = collect_docling_form_parts(multipart, limit).await?;

    let (data, mime_type, filename) = file_data.ok_or_else(|| {
        ApiError::validation(crate::error::XbergError::validation(
            "No file provided. Upload a file with field name 'files'.",
        ))
    })?;

    // Honor the server's user config as the base, then merge the per-request config —
    // same capability as `/v2/extract`.
    let config = openweb_config(
        &state.default_config,
        config_json.as_deref(),
        state.allow_caller_llm_env_credentials,
    )?;

    let (data, mime_type) = resolve_openweb_bytes(data, mime_type, filename, &config).await?;
    Ok(PreparedDoclingRequest {
        data,
        mime_type,
        config,
    })
}

fn docling_success(content: String) -> DoclingCompatResponse {
    DoclingCompatResponse {
        document: DoclingCompatDocument { md_content: content },
        status: "success".to_string(),
        errors: Vec::new(),
    }
}

fn docling_failure(message: String) -> DoclingCompatResponse {
    DoclingCompatResponse {
        document: DoclingCompatDocument {
            md_content: String::new(),
        },
        status: "failure".to_string(),
        errors: vec![DoclingCompatError { error_message: message }],
    }
}

/// OpenWebUI "Docling" engine handler (docling-serve compatible).
///
/// POST /v1/convert/file
///
/// Accepts multipart form-data with a `files` field containing the document.
/// Returns a JSON response matching docling-serve's `/v1/convert/file` contract.
///
/// OpenWebUI reads only `document.md_content` from the response.
#[utoipa::path(
    post,
    path = "/v1/convert/file",
    tag = "openweb",
    request_body(content = DoclingMultipartForm, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "Document converted", body = DoclingCompatResponse),
        (status = 400, description = "Bad request", body = crate::api::types::ErrorResponse),
        (status = 422, description = "Unprocessable entity - the document could not be parsed or was refused by a security limit", body = crate::api::types::ErrorResponse),
        (status = 499, description = "Client closed request - the extraction was cancelled", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
        (status = 501, description = "Not implemented - a required optional dependency is missing", body = crate::api::types::ErrorResponse),
        (status = 503, description = "Server busy - every request admission slot was busy at the request deadline", body = crate::api::types::ErrorResponse),
        (status = 504, description = "Gateway timeout - the extraction exceeded its time limit or the request exceeded its deadline, including while waiting for a document slot", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(
    feature = "otel",
    tracing::instrument(name = "api.openweb_docling", skip(state, permit, limit, multipart))
)]
pub(crate) async fn openweb_docling_handler(
    State(state): State<ApiState>,
    permit: Option<axum::Extension<super::admission::AdmissionPermit>>,
    limit: Option<axum::Extension<MaxFieldBytes>>,
    MultipartApi(multipart): MultipartApi,
) -> Result<Json<DoclingCompatResponse>, ApiError> {
    let prepared = prepare_docling_request(&state, limit, multipart).await?;
    let cancel_on_drop = crate::cancellation::CancelOnDrop::new();
    let extraction = extract_document(
        prepared.data,
        prepared.mime_type,
        prepared.config,
        cancel_on_drop.options(),
    );
    let result =
        super::admission::run_holding_admission(permit.map(|axum::Extension(permit)| permit), extraction).await??;
    cancel_on_drop.disarm();

    Ok(Json(docling_success(result.content)))
}

/// Docling-compatible async conversion handler.
///
/// POST /v1/convert/file/async
///
/// Accepts the same multipart form as `/v1/convert/file`, queues a conversion job and returns
/// the Docling task id/status response immediately. Poll `GET /v1/status/poll/{task_id}` and
/// fetch `GET /v1/result/{task_id}` when it succeeds.
#[utoipa::path(
    post,
    path = "/v1/convert/file/async",
    tag = "openweb",
    request_body(content = DoclingMultipartForm, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "Conversion task accepted", body = DoclingTaskStatusResponse),
        (status = 400, description = "Bad request", body = crate::api::types::ErrorResponse),
        (status = 422, description = "Unprocessable entity - the document was refused by a security limit", body = crate::api::types::ErrorResponse),
        (status = 429, description = "Too many active jobs or queued inputs at the byte limit", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
        (status = 503, description = "Server busy - every request admission slot was busy at the request deadline", body = crate::api::types::ErrorResponse),
        (status = 504, description = "Gateway timeout - the extraction exceeded its time limit or the request exceeded its deadline, including while waiting for a document slot", body = crate::api::types::ErrorResponse),
    )
)]
#[cfg_attr(
    feature = "otel",
    tracing::instrument(name = "api.openweb_docling_async", skip(state, _capacity, limit, multipart))
)]
pub(crate) async fn openweb_docling_async_handler(
    State(state): State<ApiState>,
    _capacity: JobCapacity,
    limit: Option<axum::Extension<MaxFieldBytes>>,
    MultipartApi(multipart): MultipartApi,
) -> Result<Json<DoclingTaskStatusResponse>, ApiError> {
    let prepared = prepare_docling_request(&state, limit, multipart).await?;
    let input_bytes = prepared.data.len();
    let Some(reservation) = state.job_store.reserve_bytes(input_bytes) else {
        return Err(queued_bytes_error());
    };
    // Created after the last fallible step: a rejected submission must not hold a slot.
    let Some(job_id) = state.job_store.create_job() else {
        return Err(too_many_jobs_error());
    };
    let cancel_token = state.job_store.cancellation_token(&job_id);
    let guard = JobAbortGuard {
        store: Arc::clone(&state.job_store),
        job_id: job_id.clone(),
        _input_bytes: reservation,
    };
    let job_timeout_secs = state.job_timeout_secs;
    tokio::spawn(run_docling_extraction_job(
        guard,
        prepared,
        cancel_token,
        job_timeout_secs,
    ));

    Ok(Json(DoclingTaskStatusResponse {
        task_id: job_id,
        task_type: "convert".to_string(),
        task_status: "pending".to_string(),
        task_position: None,
        error_message: None,
    }))
}

/// Run one Docling async conversion job to its terminal state.
async fn run_docling_extraction_job(
    guard: JobAbortGuard,
    prepared: PreparedDoclingRequest,
    cancel_token: Option<crate::cancellation::CancellationToken>,
    job_timeout_secs: u64,
) {
    let store = Arc::clone(&guard.store);
    let job_id = guard.job_id.clone();
    let Some(_slot) = store.acquire_execution_slot(&job_id).await else {
        return;
    };
    store.set_running(&job_id, super::jobs::now_rfc3339());

    let timeout_secs = resolve_job_timeout_secs(prepared.config.extraction_timeout_secs, job_timeout_secs);
    let timeout_dur = Duration::from_secs(timeout_secs);
    let options = crate::cancellation::ExtractOptions {
        cancel: cancel_token.clone(),
        ..Default::default()
    };
    let extraction = extract_document(prepared.data, prepared.mime_type, prepared.config, options);
    let extraction_fut = async move {
        match extraction.await {
            Ok(document) => serde_json::to_value(docling_success(document.content))
                .map_err(|error| job_error(ErrorCode::Serialization, format!("failed to serialize result: {error}"))),
            Err(error) => Err(ApiError::from(error).body),
        }
    };
    settle_job(&store, &job_id, timeout_dur, cancel_token, extraction_fut).await;
}

fn task_not_found(task_id: &str) -> ApiError {
    ApiError::with_message(
        StatusCode::NOT_FOUND,
        ErrorCode::NotFound,
        format!("Task '{task_id}' not found or expired"),
    )
}

/// Docling-compatible task status polling handler.
///
/// GET /v1/status/poll/{task_id}
#[utoipa::path(
    get,
    path = "/v1/status/poll/{task_id}",
    tag = "openweb",
    params(
        ("task_id" = String, Path, description = "Task ID returned by POST /v1/convert/file/async"),
    ),
    responses(
        (status = 200, description = "Conversion task status", body = DoclingTaskStatusResponse),
        (status = 404, description = "Task not found or expired", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error", body = crate::api::types::ErrorResponse),
    )
)]
pub(crate) async fn openweb_docling_status_handler(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
) -> Result<Json<DoclingTaskStatusResponse>, ApiError> {
    let Some(snapshot) = state.job_store.get(&task_id) else {
        return Err(task_not_found(&task_id));
    };
    let (task_status, error_message) = match snapshot.state {
        JobState::Pending => ("pending", None),
        JobState::Running => ("started", None),
        JobState::Completed => ("success", None),
        JobState::Failed => ("failure", snapshot.error.clone()),
        JobState::Cancelled => (
            "failure",
            Some(
                snapshot
                    .error
                    .clone()
                    .unwrap_or_else(|| "conversion was cancelled".to_string()),
            ),
        ),
    };
    Ok(Json(DoclingTaskStatusResponse {
        task_id: snapshot.job_id.clone(),
        task_type: "convert".to_string(),
        task_status: task_status.to_string(),
        task_position: None,
        error_message,
    }))
}

/// Docling-compatible task result handler.
///
/// GET /v1/result/{task_id}
#[utoipa::path(
    get,
    path = "/v1/result/{task_id}",
    tag = "openweb",
    params(
        ("task_id" = String, Path, description = "Task ID returned by POST /v1/convert/file/async"),
    ),
    responses(
        (status = 200, description = "Converted document result, with errors reported when status is failure", body = DoclingCompatResponse),
        (status = 404, description = "Task not found, or its result is not ready", body = crate::api::types::ErrorResponse),
        (status = 500, description = "Internal server error - a completed task has no stored result", body = crate::api::types::ErrorResponse),
    )
)]
pub(crate) async fn openweb_docling_result_handler(
    State(state): State<ApiState>,
    Path(task_id): Path<String>,
) -> Result<Response, ApiError> {
    let Some(snapshot) = state.job_store.get(&task_id) else {
        return Err(task_not_found(&task_id));
    };
    match snapshot.state {
        JobState::Pending | JobState::Running => Err(ApiError::with_message(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            "Task result not found. Please wait for a completion status.",
        )),
        JobState::Completed => {
            let Some(result) = snapshot.result_json() else {
                return Err(ApiError::with_message(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Serialization,
                    "completed task has no stored result",
                ));
            };
            Ok(([(header::CONTENT_TYPE, "application/json")], result.to_string()).into_response())
        }
        JobState::Failed | JobState::Cancelled => {
            let fallback = if snapshot.state == JobState::Cancelled {
                "conversion was cancelled"
            } else {
                "conversion failed"
            };
            let message = snapshot.error.clone().unwrap_or_else(|| fallback.to_string());
            Ok((StatusCode::OK, Json(docling_failure(message))).into_response())
        }
    }
}

/// The two pieces a Docling-compatible multipart request can carry: the uploaded file
/// (bytes, MIME type, filename) and the per-request configuration as a JSON string.
struct DoclingFormParts {
    file_data: Option<(Bytes, String, Option<String>)>,
    config_json: Option<String>,
}

/// Drain the multipart body of a `/v1/convert/file` request into its file and config parts.
async fn collect_docling_form_parts(
    mut multipart: axum::extract::Multipart,
    limit: MaxFieldBytes,
) -> Result<DoclingFormParts, ApiError> {
    let mut file_data: Option<(Bytes, String, Option<String>)> = None;
    let mut config_json: Option<String> = None;
    let mut flat_config = serde_json::Map::new();

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::validation(crate::error::XbergError::validation(e.to_string())))?
    {
        let field_name = field.name().unwrap_or("").to_string();

        match field_name.as_str() {
            "files" | "file" => {
                let file_name = field.file_name().map(|s| s.to_string());
                let content_type = field.content_type().map(|s| s.to_string());
                let data = limit.read(field).await?;

                let mime_type = content_type.unwrap_or_else(|| crate::core::mime::OCTET_STREAM_MIME_TYPE.to_string());
                file_data = Some((data, mime_type, file_name));
            }
            // A client that sends the whole config as one JSON blob: the /v2/extract field name
            // "config", or the "parameters" label.
            "config" | "parameters" => {
                let text = limit.read_text(field).await?;
                if !text.trim().is_empty() {
                    config_json = Some(text);
                }
            }
            // OpenWebUI's Docling client sends one form field per parameter. A field named after
            // a setting is configuration; Docling's own knobs (`image_export_mode`,
            // `md_page_break_placeholder`) stay ignored.
            name if is_config_field(name) => {
                let text = limit.read_text(field).await?;
                flat_config.insert(name.to_string(), form_value_to_json(&text));
            }
            _ => {}
        }
    }

    if !flat_config.is_empty() {
        config_json = Some(add_flat_fields(config_json, flat_config));
    }

    Ok(DoclingFormParts { file_data, config_json })
}

/// Add the flat form fields to the config blob, which keeps precedence where both set a value. A
/// blob that is not a JSON object is left as it is, for config resolution to refuse.
fn add_flat_fields(blob: Option<String>, flat: serde_json::Map<String, serde_json::Value>) -> String {
    let Some(blob) = blob else {
        return serde_json::Value::Object(flat).to_string();
    };
    let Ok(serde_json::Value::Object(mut config)) = serde_json::from_str(&blob) else {
        return blob;
    };
    // The merge refuses `ocr_mode` beside a 1.x switch, and the blob wins over both.
    let is_switch = |name: &str| matches!(name, "force_ocr" | "force_ocr_pages" | "disable_ocr" | "ocr_strategy");
    let has_mode = config.contains_key("ocr_mode");
    let has_switch = config.keys().any(|name| is_switch(name));
    for (name, value) in flat {
        let superseded = (has_mode && is_switch(&name)) || (has_switch && name == "ocr_mode");
        if !superseded {
            config.entry(name).or_insert(value);
        }
    }
    serde_json::Value::Object(config).to_string()
}

/// Convert one multipart form value into JSON for the config merge.
///
/// Form values are always strings, and OpenWebUI's Python client renders booleans as
/// `True`/`False`, which no JSON parser accepts.
fn form_value_to_json(raw: &str) -> serde_json::Value {
    match raw.trim() {
        "True" => serde_json::Value::Bool(true),
        "False" => serde_json::Value::Bool(false),
        trimmed => serde_json::from_str(trimmed).unwrap_or_else(|_| serde_json::Value::String(raw.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
        routing::{get, post, put},
    };
    use tower::ServiceExt;

    use super::*;

    #[cfg(feature = "office")]
    #[tokio::test]
    async fn uploads_are_sniffed_under_the_configured_limits() {
        use crate::core::mime::{DOCX_MIME_TYPE, docx_only_package_inspection_recognises};
        use crate::extractors::security::SecurityLimits;

        let one_file = SecurityLimits {
            max_files_in_archive: 1,
            ..Default::default()
        };

        for (security_limits, expected) in [(None, DOCX_MIME_TYPE), (Some(one_file), "application/zip")] {
            let config = crate::ExtractionConfig {
                security_limits,
                ..Default::default()
            };
            let (_, mime_type) = resolve_openweb_bytes(
                docx_only_package_inspection_recognises().into(),
                "application/octet-stream".to_string(),
                None,
                &config,
            )
            .await
            .unwrap();

            assert_eq!(mime_type, expected);
        }
    }

    #[test]
    fn openweb_config_rejects_caller_transport_settings_before_merge() {
        let operator = crate::ExtractionConfig::default();
        let error = openweb_config(
            &operator,
            Some(r#"{"ner":{"llm":{"load_env":false}},"use_cache":"invalid"}"#),
            false,
        )
        .expect_err("caller transport settings must be rejected");
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.body.message.contains("ner.llm.load_env"), "{:?}", error.body);
    }

    #[test]
    fn openweb_config_rejects_caller_llm_stage_on_server_env_credentials() {
        let error = openweb_config(
            &crate::ExtractionConfig::default(),
            Some(r#"{"ocr":{"vlm_config":{"model":"openai/gpt-4o-mini"}}}"#),
            false,
        )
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
    #[cfg(all(feature = "redaction", feature = "ner"))]
    fn openweb_config_rejects_redaction_llm_stage_on_server_env_credentials() {
        let error = openweb_config(
            &crate::ExtractionConfig::default(),
            Some(r#"{"redaction":{"ner":{"backend":"llm","llm":{"model":"openai/gpt-4o-mini"}}}}"#),
            false,
        )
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
    fn openweb_config_rejects_caller_tessdata_path() {
        let error = openweb_config(
            &crate::ExtractionConfig::default(),
            Some(r#"{"ocr":{"tessdata_path":"/tmp/attacker-tessdata"}}"#),
            false,
        )
        .expect_err("caller tessdata_path must be rejected");

        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            error.body.message,
            "Validation error: Caller extraction config may not set ocr.tessdata_path"
        );
    }

    #[test]
    fn openweb_config_keeps_operator_timeout_when_caller_removes_it() {
        let operator = crate::ExtractionConfig {
            extraction_timeout_secs: 30,
            ..Default::default()
        };

        let config = openweb_config(&operator, Some(r#"{"extraction_timeout_secs":null}"#), false).unwrap();

        assert_eq!(config.extraction_timeout_secs, 30);
        let config = openweb_config(&operator, Some(r#"{"extraction_timeout_secs":0}"#), false).unwrap();
        assert_eq!(config.extraction_timeout_secs, 30);
    }

    #[test]
    #[cfg(feature = "url-config-types")]
    fn openweb_config_preserves_operator_egress_and_valid_overrides() {
        let mut operator = crate::ExtractionConfig::default();
        operator.url.crawl.ssrf.max_redirects = 2;
        operator.url.crawl.max_depth = Some(10);
        operator.output_format = crate::core::config::OutputFormat::Json;

        let config = openweb_config(
            &operator,
            Some(r#"{"url":{"crawl":{"max_depth":3}},"use_cache":false}"#),
            false,
        )
        .unwrap();
        assert_eq!(config.url.crawl.max_depth, Some(3));
        assert_eq!(config.url.crawl.ssrf.max_redirects, 2);
        assert_eq!(config.output_format, operator.output_format);
        assert!(!config.use_cache);
    }

    /// Tiny real fixture (39 bytes) from the shared `test_documents` corpus: plain text,
    /// no OCR/network required, extracts to non-empty Markdown quickly.
    fn fixture_bytes() -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/text/plain.txt");
        std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()))
    }

    fn test_router() -> Router {
        test_router_with_config(crate::ExtractionConfig::default())
    }

    fn test_router_with_config(config: crate::ExtractionConfig) -> Router {
        let state = ApiState {
            default_config: std::sync::Arc::new(config),
            #[cfg(feature = "api")]
            job_store: std::sync::Arc::new(crate::api::jobs::JobStore::new()),
            #[cfg(feature = "api")]
            job_timeout_secs: crate::core::ServerConfig::default().job_timeout_secs,
            allow_local_uri_inputs: false,
            allow_caller_llm_env_credentials: false,
            #[cfg(feature = "prometheus")]
            prometheus_registry: crate::telemetry::init_prometheus(),
        };

        Router::new()
            .route("/process", put(openweb_external_handler))
            .route("/v1/convert/file", post(openweb_docling_handler))
            .route("/v1/convert/file/async", post(openweb_docling_async_handler))
            .route("/v1/status/poll/{task_id}", get(openweb_docling_status_handler))
            .route("/v1/result/{task_id}", get(openweb_docling_result_handler))
            .route("/v2/extract", post(crate::api::handlers::extract_handler))
            .with_state(state)
    }

    fn docling_body(boundary: &str, config: Option<&str>) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"plain.txt\"\r\nContent-Type: text/plain\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&fixture_bytes());
        body.extend_from_slice(b"\r\n");
        if let Some(cfg) = config {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"config\"\r\n\r\n{cfg}\r\n").as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    fn docling_json_body(boundary: &str, content_type: &str, config: Option<&str>) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"report.txt\"\r\nContent-Type: {content_type}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(br#"{"kind":"report"}"#);
        body.extend_from_slice(b"\r\n");
        if let Some(config) = config {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"config\"\r\n\r\n{config}\r\n")
                    .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    /// A body in the shape OpenWebUI's `DoclingLoader` actually sends: the file plus one
    /// form field per parameter, rather than a single JSON blob.
    fn docling_body_with_fields(boundary: &str, fields: &[(&str, &str)]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"plain.txt\"\r\nContent-Type: text/plain\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&fixture_bytes());
        body.extend_from_slice(b"\r\n");
        for (name, value) in fields {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                    .as_bytes(),
            );
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    async fn docling_flat_response(fields: &[(&str, &str)]) -> (StatusCode, String) {
        let app = test_router();
        let boundary = "flatboundary";
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(docling_body_with_fields(boundary, fields)))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let content = serde_json::from_slice::<DoclingCompatResponse>(&bytes)
            .map(|parsed| parsed.document.md_content)
            .unwrap_or_default();
        (status, content)
    }

    async fn docling_md_content(config: Option<&str>) -> String {
        let app = test_router();
        let boundary = "cfgboundary";
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(docling_body(boundary, config)))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        serde_json::from_slice::<DoclingCompatResponse>(&bytes)
            .expect("response parses")
            .document
            .md_content
    }

    /// Passes config resolution and is refused only when extraction starts.
    const REFUSED_AT_EXTRACTION: &str = r#"{"ocr_mode":{"mode":"force"},"ocr":{"enabled":false}}"#;

    async fn send(app: &Router, request: Request<Body>) -> (StatusCode, serde_json::Value) {
        let response = app.clone().oneshot(request).await.expect("handler responded");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        (status, serde_json::from_slice(&bytes).expect("response JSON"))
    }

    fn multipart_request(uri: &str, body: Vec<u8>) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "multipart/form-data; boundary=b")
            .body(Body::from(body))
            .expect("valid request")
    }

    fn get_request(uri: String) -> Request<Body> {
        Request::builder().uri(uri).body(Body::empty()).expect("valid request")
    }

    /// Submit an async Docling conversion and return its task id and terminal status.
    async fn run_docling_job(app: &Router, body: Vec<u8>) -> (String, DoclingTaskStatusResponse) {
        let (status, submitted) = send(app, multipart_request("/v1/convert/file/async", body)).await;
        assert_eq!(status, StatusCode::OK, "{submitted}");
        let task_id = submitted["task_id"].as_str().expect("task id").to_owned();
        let snapshot = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let (_, body) = send(app, get_request(format!("/v1/status/poll/{task_id}"))).await;
                let snapshot: DoclingTaskStatusResponse = serde_json::from_value(body).expect("status response");
                if snapshot.task_status == "success" || snapshot.task_status == "failure" {
                    return snapshot;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the job must finish");
        (task_id, snapshot)
    }

    /// The status and message `/v2/extract` answers for [`REFUSED_AT_EXTRACTION`].
    async fn extract_refusal(app: &Router) -> (StatusCode, serde_json::Value) {
        let body =
            format!(r#"{{"inputs":[{{"text":"body","mime_type":"text/plain"}}],"config":{REFUSED_AT_EXTRACTION}}}"#);
        let request = Request::builder()
            .method("POST")
            .uri("/v2/extract")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("valid request");
        let (status, mut body) = send(app, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        (status, body["message"].take())
    }

    #[tokio::test]
    async fn openweb_process_refuses_a_config_that_extract_refuses() {
        let app = test_router();
        let expected = extract_refusal(&app).await;
        let request = Request::builder()
            .method("PUT")
            .uri("/process")
            .header("content-type", "text/plain")
            .header("X-Config", REFUSED_AT_EXTRACTION)
            .body(Body::from("body"))
            .expect("valid request");

        let (status, mut body) = send(&app, request).await;

        assert_eq!((status, body["message"].take()), expected);
    }

    #[tokio::test]
    async fn openweb_docling_refuses_a_config_that_extract_refuses() {
        let app = test_router();
        let expected = extract_refusal(&app).await;
        let request = multipart_request(
            "/v1/convert/file",
            docling_json_body("b", "application/json", Some(REFUSED_AT_EXTRACTION)),
        );

        let (status, mut body) = send(&app, request).await;

        assert_eq!((status, body["message"].take()), expected);
    }

    #[tokio::test]
    async fn a_docling_job_fails_with_the_message_extract_gives_for_its_config() {
        let app = test_router();
        let (_, message) = extract_refusal(&app).await;

        let (_, snapshot) = run_docling_job(
            &app,
            docling_json_body("b", "application/json", Some(REFUSED_AT_EXTRACTION)),
        )
        .await;

        assert_eq!(snapshot.task_status, "failure");
        assert_eq!(snapshot.error_message.as_deref(), message.as_str());
    }

    #[cfg(all(feature = "url-ingestion", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn openweb_process_does_not_follow_document_urls() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw("linked page", "text/plain"))
            .mount(&server)
            .await;
        let mut operator = crate::ExtractionConfig::default();
        operator.url.crawl = crawlberg::CrawlConfig::builder()
            .allow_private_networks(true)
            .respect_robots_txt(false)
            .build();
        operator.url.crawl.download_documents = true;
        operator.url.crawl.follow_document_urls = true;
        operator.url.crawl.document_url_depth = Some(1);
        let app = test_router_with_config(operator);
        let text = format!("see {}/linked", server.uri());
        let request = Request::builder()
            .method("PUT")
            .uri("/process")
            .header("content-type", "text/plain")
            .body(Body::from(text.clone()))
            .expect("valid request");

        let (status, body) = send(&app, request).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            server.received_requests().await.expect("requests are recorded").len(),
            0
        );

        // The same operator config does fetch on `/v2/extract`, so the count above can fail.
        let extract = Request::builder()
            .method("POST")
            .uri("/v2/extract")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({"inputs": [{"text": text, "mime_type": "text/plain"}]}).to_string(),
            ))
            .expect("valid request");
        let (status, body) = send(&app, extract).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            server.received_requests().await.expect("requests are recorded").len(),
            1
        );
    }

    #[cfg(all(feature = "url-ingestion", not(target_arch = "wasm32")))]
    #[tokio::test]
    async fn a_callers_url_is_fetched_without_the_operators_crawl_credentials() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_raw("page", "text/plain"))
            .mount(&server)
            .await;
        let mut operator = crate::ExtractionConfig::default();
        operator.url.crawl = crawlberg::CrawlConfig::builder()
            .allow_private_networks(true)
            .respect_robots_txt(false)
            .build();
        operator.url.crawl.auth =
            serde_json::from_value(serde_json::json!({"type": "bearer", "token": "t"})).expect("auth config");
        operator
            .url
            .crawl
            .custom_headers
            .insert("x-operator".to_string(), "t".to_string());
        let app = test_router_with_config(operator);
        let request = Request::builder()
            .method("POST")
            .uri("/v2/extract")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({"inputs": [{"kind": "uri", "uri": format!("{}/page", server.uri())}]}).to_string(),
            ))
            .expect("valid request");

        let (status, body) = send(&app, request).await;

        assert_eq!(status, StatusCode::OK, "{body}");
        let requests = server.received_requests().await.expect("requests are recorded");
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].headers.contains_key("authorization"));
        assert!(!requests[0].headers.contains_key("x-operator"));
    }

    #[tokio::test]
    async fn openweb_routes_keep_their_response_shapes() {
        let app = test_router();
        let octet_stream = crate::core::mime::OCTET_STREAM_MIME_TYPE;
        let docling = serde_json::json!({"document": {"md_content": "kind: report\n"}, "status": "success"});

        let process = Request::builder()
            .method("PUT")
            .uri("/process")
            .header("content-type", octet_stream)
            .header("X-Filename", "report.txt")
            .body(Body::from(r#"{"kind":"report"}"#))
            .expect("valid request");
        assert_eq!(
            send(&app, process).await,
            (
                StatusCode::OK,
                serde_json::json!({"page_content": "kind: report\n", "metadata": {"source": "report.txt"}})
            )
        );

        let convert = multipart_request("/v1/convert/file", docling_json_body("b", octet_stream, None));
        assert_eq!(send(&app, convert).await, (StatusCode::OK, docling.clone()));

        let (task_id, snapshot) = run_docling_job(&app, docling_json_body("b", octet_stream, None)).await;
        assert_eq!(snapshot.task_status, "success", "{:?}", snapshot.error_message);
        let result = send(&app, get_request(format!("/v1/result/{task_id}"))).await;
        assert_eq!(result, (StatusCode::OK, docling));
    }

    #[cfg(feature = "html")]
    const HEADING_HTML: &str = "<html><body><h1>Title</h1></body></html>";

    #[cfg(feature = "html")]
    async fn heading_page_content(config: Option<&str>) -> String {
        let mut builder = Request::builder()
            .method("PUT")
            .uri("/process")
            .header("content-type", "text/html");
        if let Some(config) = config {
            builder = builder.header("X-Config", config);
        }
        let response = test_router()
            .oneshot(builder.body(Body::from(HEADING_HTML)).expect("valid request"))
            .await
            .expect("handler responded");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        serde_json::from_slice::<OpenWebDocumentResponse>(&bytes)
            .expect("response parses")
            .page_content
    }

    #[cfg(feature = "html")]
    async fn heading_md_content(config: Option<&str>) -> String {
        let boundary = "headingboundary";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"heading.html\"\r\n\
             Content-Type: text/html\r\n\r\n{HEADING_HTML}\r\n"
        );
        if let Some(config) = config {
            body.push_str(&format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"config\"\r\n\r\n{config}\r\n"
            ));
        }
        body.push_str(&format!("--{boundary}--\r\n"));
        let response = test_router()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(body))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        serde_json::from_slice::<DoclingCompatResponse>(&bytes)
            .expect("response parses")
            .document
            .md_content
    }

    #[cfg(feature = "html")]
    #[tokio::test]
    async fn openweb_process_returns_plain_text_when_the_request_selects_plain() {
        let plain = heading_page_content(Some(r#"{"output_format":"plain"}"#)).await;
        assert!(plain.contains("Title"), "{plain:?}");
        assert!(!plain.contains("# Title"), "{plain:?}");

        let unspecified = heading_page_content(None).await;
        assert!(unspecified.contains("# Title"), "{unspecified:?}");
    }

    #[cfg(feature = "html")]
    #[tokio::test]
    async fn openweb_docling_returns_plain_text_when_the_request_selects_plain() {
        let plain = heading_md_content(Some(r#"{"output_format":"plain"}"#)).await;
        assert!(plain.contains("Title"), "{plain:?}");
        assert!(!plain.contains("# Title"), "{plain:?}");

        let unspecified = heading_md_content(None).await;
        assert!(unspecified.contains("# Title"), "{unspecified:?}");
    }

    #[tokio::test]
    async fn openweb_process_returns_markdown_and_source() {
        let app = test_router();

        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", "text/plain")
                    .header("X-Filename", "plain.txt")
                    .body(Body::from(fixture_bytes()))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: OpenWebDocumentResponse =
            serde_json::from_slice(&bytes).expect("response parses as OpenWebDocumentResponse");
        assert!(!parsed.page_content.is_empty(), "page_content must be non-empty");
        assert_eq!(parsed.metadata.source, "plain.txt");
    }

    #[tokio::test]
    async fn openweb_process_detects_json_content_despite_txt_filename_by_default() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", crate::core::mime::OCTET_STREAM_MIME_TYPE)
                    .header("X-Filename", "report.txt")
                    .body(Body::from(r#"{"kind":"report"}"#))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: OpenWebDocumentResponse = serde_json::from_slice(&bytes).expect("response parses");
        assert_eq!(parsed.page_content, "kind: report\n");
    }

    #[tokio::test]
    async fn openweb_process_detects_json_content_despite_txt_filename_in_content_only_mode() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", crate::core::mime::OCTET_STREAM_MIME_TYPE)
                    .header("X-Filename", "report.txt")
                    .header("X-Config", r#"{"mime_detection_policy":"content_only"}"#)
                    .body(Body::from(r#"{"kind":"report"}"#))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: OpenWebDocumentResponse = serde_json::from_slice(&bytes).expect("response parses");
        assert_eq!(parsed.page_content, "kind: report\n");
    }

    #[tokio::test]
    async fn openweb_process_keeps_specific_content_type_authoritative() {
        let response = test_router()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", "text/plain")
                    .header("X-Filename", "report.json")
                    .header("X-Config", r#"{"mime_detection_policy":"content_only"}"#)
                    .body(Body::from(r#"{"kind":"report"}"#))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: OpenWebDocumentResponse = serde_json::from_slice(&bytes).expect("response parses");
        assert_eq!(parsed.page_content, "{\"kind\":\"report\"}\n");
    }

    #[tokio::test]
    async fn openweb_process_rejects_empty_body() {
        let app = test_router();

        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", "text/plain")
                    .header("X-Filename", "empty.txt")
                    .body(Body::empty())
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn openweb_process_url_decodes_filename_header() {
        let app = test_router();

        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", "text/plain")
                    .header("X-Filename", "my%20file.txt")
                    .body(Body::from(fixture_bytes()))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: OpenWebDocumentResponse =
            serde_json::from_slice(&bytes).expect("response parses as OpenWebDocumentResponse");
        assert_eq!(parsed.metadata.source, "my file.txt");
    }

    #[tokio::test]
    async fn openweb_docling_convert_returns_md_content() {
        let app = test_router();
        let boundary = "testboundary123";

        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"plain.txt\"\r\nContent-Type: text/plain\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&fixture_bytes());
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(body))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);

        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: DoclingCompatResponse =
            serde_json::from_slice(&bytes).expect("response parses as DoclingCompatResponse");
        assert!(!parsed.document.md_content.is_empty(), "md_content must be non-empty");
        assert_eq!(parsed.status, "success");
    }

    #[tokio::test]
    async fn openweb_docling_detects_json_content_despite_txt_filename_by_default() {
        let boundary = "doclingprefercontentboundary";
        let response = test_router()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(docling_json_body(
                        boundary,
                        crate::core::mime::OCTET_STREAM_MIME_TYPE,
                        None,
                    )))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: DoclingCompatResponse = serde_json::from_slice(&bytes).expect("response parses");
        assert_eq!(parsed.document.md_content, "kind: report\n");
    }

    #[tokio::test]
    async fn openweb_docling_detects_json_content_despite_txt_filename_in_content_only_mode() {
        let boundary = "doclingcontentonlyboundary";
        let response = test_router()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(docling_json_body(
                        boundary,
                        crate::core::mime::OCTET_STREAM_MIME_TYPE,
                        Some(r#"{"mime_detection_policy":"content_only"}"#),
                    )))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let parsed: DoclingCompatResponse = serde_json::from_slice(&bytes).expect("response parses");
        assert_eq!(parsed.document.md_content, "kind: report\n");
    }

    #[tokio::test]
    async fn openweb_docling_rejects_missing_file() {
        let app = test_router();
        let boundary = "testboundary";
        let body = format!("--{boundary}--\r\n");

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(body))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    /// A `config` field is now parsed and merged: an invalid config must fail the request
    /// rather than being silently ignored (regression for the OpenWebUI params-ignored bug).
    #[tokio::test]
    async fn openweb_docling_rejects_invalid_config() {
        let app = test_router();
        let boundary = "badcfg";
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(docling_body(
                        boundary,
                        Some(r#"{"use_cache":"not_a_bool"}"#),
                    )))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    /// A per-request `config` field changes the rendered output — proof the config now
    /// reaches the pipeline instead of being dropped.
    #[tokio::test]
    async fn openweb_docling_config_field_changes_output() {
        let markdown = docling_md_content(None).await;
        let json = docling_md_content(Some(r#"{"output_format":"json"}"#)).await;
        assert_ne!(
            markdown, json,
            "config output_format should change the rendered content"
        );
    }

    /// OpenWebUI flattens its parameters into one form field per key, so a flattened field
    /// has to reach the config instead of being dropped.
    #[tokio::test]
    async fn openweb_docling_flat_form_field_changes_output() {
        let markdown = docling_md_content(None).await;
        let (status, json) = docling_flat_response(&[("output_format", "json")]).await;

        assert_eq!(status, StatusCode::OK);
        assert_ne!(markdown, json, "a flattened output_format field must reach the config");
    }

    /// `image_export_mode` and `md_page_break_placeholder` are Docling's own parameters and
    /// are sent on every OpenWebUI request. They have no xberg equivalent, so they must stay
    /// ignored rather than failing the request.
    #[tokio::test]
    async fn openweb_docling_ignores_docling_only_form_fields() {
        let markdown = docling_md_content(None).await;
        let (status, json) = docling_flat_response(&[
            ("image_export_mode", "placeholder"),
            ("md_page_break_placeholder", "\u{c}"),
            ("output_format", "json"),
        ])
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_ne!(markdown, json);
    }

    /// The parameter set from the report, in the encoding OpenWebUI's Python client produces:
    /// every value a string, booleans rendered `True`/`False`. `output_format` carries the
    /// assertion because the reporter's own values all render identically to the defaults,
    /// which is why the bug was invisible from the response alone.
    #[tokio::test]
    async fn openweb_docling_accepts_python_rendered_form_values() {
        let markdown = docling_md_content(None).await;
        let (status, json) = docling_flat_response(&[
            ("image_export_mode", "placeholder"),
            ("force_ocr", "False"),
            ("output_format", "json"),
            ("extraction_timeout_secs", "7200"),
            ("disable_ocr", "True"),
        ])
        .await;

        assert_eq!(status, StatusCode::OK, "Python-rendered values must coerce, not 400");
        assert_ne!(markdown, json, "the flattened parameters must reach the config");
    }

    async fn docling_config(fields: &[(&str, &str)]) -> crate::ExtractionConfig {
        use axum::extract::FromRequest;

        let boundary = "fieldboundary";
        let request = Request::builder()
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(Body::from(docling_body_with_fields(boundary, fields)))
            .expect("valid request");
        let multipart = axum::extract::Multipart::from_request(request, &())
            .await
            .expect("multipart body");
        let state = ApiState {
            default_config: std::sync::Arc::new(crate::ExtractionConfig::default()),
            #[cfg(feature = "api")]
            job_store: std::sync::Arc::new(crate::api::jobs::JobStore::new()),
            #[cfg(feature = "api")]
            job_timeout_secs: crate::core::ServerConfig::default().job_timeout_secs,
            allow_local_uri_inputs: false,
            allow_caller_llm_env_credentials: false,
            #[cfg(feature = "prometheus")]
            prometheus_registry: crate::telemetry::init_prometheus(),
        };
        prepare_docling_request(&state, None, multipart)
            .await
            .expect("the request is accepted")
            .config
    }

    #[tokio::test]
    async fn openweb_docling_applies_the_1x_ocr_switches() {
        let forced = docling_config(&[("force_ocr", "True")]).await;
        assert!(forced.ocr_mode.forces_all());

        let disabled = docling_config(&[("disable_ocr", "True")]).await;
        assert_eq!(disabled.ocr_mode, crate::core::config::OcrMode::Disabled);
    }

    #[tokio::test]
    async fn openweb_docling_blob_ocr_setting_wins_over_the_other_spelling_in_a_field() {
        let mode_field = [
            ("config", r#"{"disable_ocr":true}"#),
            ("ocr_mode", r#"{"mode":"force"}"#),
        ];
        assert_eq!(
            docling_config(&mode_field).await.ocr_mode,
            crate::core::config::OcrMode::Disabled
        );

        let switch_field = [("config", r#"{"ocr_mode":{"mode":"force"}}"#), ("disable_ocr", "True")];
        assert!(docling_config(&switch_field).await.ocr_mode.forces_all());
    }

    #[cfg(feature = "redaction")]
    #[tokio::test]
    async fn openweb_docling_applies_redaction_when_unset_by_default() {
        let fields = [("redaction", r#"{"categories":["email"]}"#)];
        let redaction = docling_config(&fields).await.redaction.expect("redaction is set");
        assert_eq!(
            redaction.categories,
            std::collections::HashSet::from([crate::types::PiiCategory::Email])
        );

        let beside_a_blob = [fields[0], ("config", r#"{"output_format":"markdown"}"#)];
        assert!(docling_config(&beside_a_blob).await.redaction.is_some());
    }

    #[cfg(not(feature = "redaction"))]
    #[tokio::test]
    async fn openweb_docling_rejects_redaction_when_feature_is_disabled() {
        let body = docling_body_with_fields("b", &[("redaction", r#"{"categories":["email"]}"#)]);
        let request = multipart_request("/v1/convert/file", body);

        let (status, error) = send(&test_router(), request).await;

        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        let message = error["message"].as_str().expect("error message");
        assert!(
            message.contains("requires a build with the `redaction` feature"),
            "{message}"
        );
    }

    #[cfg(feature = "redaction")]
    #[tokio::test]
    async fn openweb_docling_redacts_when_the_form_asks_for_it() {
        let boundary = "redactboundary";
        let body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"a.txt\"\r\n\
             Content-Type: text/plain\r\n\r\nwrite to jane.doe@example.com today\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"redaction\"\r\n\r\n\
             {{\"categories\":[\"email\"]}}\r\n--{boundary}--\r\n"
        );
        let request = Request::builder()
            .method("POST")
            .uri("/v1/convert/file")
            .header("content-type", format!("multipart/form-data; boundary={boundary}"))
            .body(Body::from(body))
            .expect("valid request");

        let (status, json) = send(&test_router(), request).await;

        assert_eq!(status, StatusCode::OK, "{json}");
        let content = json["document"]["md_content"].as_str().expect("content");
        assert!(content.contains("write to"), "{content}");
        assert!(!content.contains("jane.doe@example.com"), "{content}");
    }

    /// An explicit JSON blob keeps precedence over flattened fields.
    #[tokio::test]
    async fn openweb_docling_config_blob_wins_over_flat_fields() {
        let app = test_router();
        let boundary = "bothboundary";
        let mut body = docling_body_with_fields(boundary, &[("output_format", "json")]);
        let closing = format!("--{boundary}--\r\n");
        body.truncate(body.len() - closing.len());
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"config\"\r\n\r\n{{\"output_format\":\"markdown\"}}\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(closing.as_bytes());

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(body))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let content = serde_json::from_slice::<DoclingCompatResponse>(&bytes)
            .expect("response parses")
            .document
            .md_content;

        assert_eq!(content, docling_md_content(None).await, "the blob must win");
    }

    #[test]
    fn form_values_coerce_python_literals_and_numbers() {
        assert_eq!(form_value_to_json("True"), serde_json::json!(true));
        assert_eq!(form_value_to_json("False"), serde_json::json!(false));
        assert_eq!(form_value_to_json("7200"), serde_json::json!(7200));
        assert_eq!(form_value_to_json("markdown"), serde_json::json!("markdown"));
    }

    /// The Docling endpoint honors the server's user config as the base when no per-request
    /// config is sent (no more unconditional force-to-Markdown).
    #[tokio::test]
    async fn openweb_docling_honors_default_config_format() {
        let cfg = crate::ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Json,
            ..Default::default()
        };
        let app = test_router_with_config(cfg);
        let boundary = "defcfg";
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/convert/file")
                    .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                    .body(Body::from(docling_body(boundary, None)))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes readable");
        let from_user_config = serde_json::from_slice::<DoclingCompatResponse>(&bytes)
            .expect("response parses")
            .document
            .md_content;
        let markdown_default = docling_md_content(None).await;
        assert_ne!(
            from_user_config, markdown_default,
            "server-configured output_format must be honored, not overridden by Markdown"
        );
    }

    /// The External endpoint accepts a per-request config via the `X-Config` header and
    /// rejects an invalid one.
    #[tokio::test]
    async fn openweb_external_rejects_invalid_x_config() {
        let app = test_router();
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/process")
                    .header("content-type", "text/plain")
                    .header("X-Filename", "plain.txt")
                    .header("X-Config", r#"{"use_cache":"not_a_bool"}"#)
                    .body(Body::from(fixture_bytes()))
                    .expect("valid request"),
            )
            .await
            .expect("handler responded");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    /// A valid `X-Config` header changes the External endpoint's rendered output.
    #[tokio::test]
    async fn openweb_external_x_config_changes_output() {
        async fn page_content(x_config: Option<&str>) -> String {
            let app = test_router();
            let mut builder = Request::builder()
                .method("PUT")
                .uri("/process")
                .header("content-type", "text/plain")
                .header("X-Filename", "plain.txt");
            if let Some(cfg) = x_config {
                builder = builder.header("X-Config", cfg);
            }
            let response = app
                .oneshot(builder.body(Body::from(fixture_bytes())).expect("valid request"))
                .await
                .expect("handler responded");
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("body bytes readable");
            serde_json::from_slice::<OpenWebDocumentResponse>(&bytes)
                .expect("response parses")
                .page_content
        }

        let markdown = page_content(None).await;
        let json = page_content(Some(r#"{"output_format":"json"}"#)).await;
        assert_ne!(markdown, json, "X-Config output_format should change rendered content");
    }

    const PROBE_CHILD_ROOT: &str = "XBERG_API_OPENWEB_PROBE_CHILD";

    fn run_probe_child(child: &str) {
        let module = module_path!().split_once("::").expect("crate module prefix").1;
        let qualified = format!("{module}::{child}");
        crate::utils::test_support::run_child_test(&qualified, PROBE_CHILD_ROOT, child, |_| {});
    }

    fn in_probe_child() -> bool {
        crate::utils::test_support::child_test_root(PROBE_CHILD_ROOT).is_some()
    }

    async fn assert_drop_cancels(request: Request<Body>, mut probe: crate::cancellation::probe::Probe) {
        let state = ApiState {
            default_config: std::sync::Arc::new(crate::ExtractionConfig::default()),
            job_store: std::sync::Arc::new(crate::api::jobs::JobStore::new()),
            job_timeout_secs: crate::core::ServerConfig::default().job_timeout_secs,
            allow_local_uri_inputs: false,
            allow_caller_llm_env_credentials: false,
            #[cfg(feature = "prometheus")]
            prometheus_registry: crate::telemetry::init_prometheus(),
        };
        let router = Router::new()
            .route("/process", put(openweb_external_handler))
            .route("/v1/convert/file", post(openweb_docling_handler))
            .with_state(state);
        let pending = tokio::spawn(router.oneshot(request));
        let token = probe.token().await;
        assert!(!token.is_cancelled());

        pending.abort();

        crate::cancellation::probe::assert_cancelled(&token).await;
    }

    #[test]
    fn dropping_an_openweb_external_request_cancels_its_extraction() {
        run_probe_child("dropping_an_openweb_external_request_cancels_its_extraction_child");
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by dropping_an_openweb_external_request_cancels_its_extraction"]
    async fn dropping_an_openweb_external_request_cancels_its_extraction_child() {
        if !in_probe_child() {
            return;
        }
        let probe = crate::cancellation::probe::Probe::register("openweb-external");
        let request = Request::builder()
            .method("PUT")
            .uri("/process")
            .header("content-type", "text/plain")
            .body(Body::from(probe.content().to_owned()))
            .expect("valid request");

        assert_drop_cancels(request, probe).await;
    }

    #[test]
    fn dropping_a_docling_request_cancels_its_extraction() {
        run_probe_child("dropping_a_docling_request_cancels_its_extraction_child");
    }

    #[tokio::test]
    #[ignore = "run in an isolated subprocess by dropping_a_docling_request_cancels_its_extraction"]
    async fn dropping_a_docling_request_cancels_its_extraction_child() {
        if !in_probe_child() {
            return;
        }
        let probe = crate::cancellation::probe::Probe::register("openweb-docling");
        let body = format!(
            "--b\r\nContent-Disposition: form-data; name=\"files\"; filename=\"probe.txt\"\r\n\
             Content-Type: text/plain\r\n\r\n{}\r\n--b--\r\n",
            probe.content()
        );
        let request = Request::builder()
            .method("POST")
            .uri("/v1/convert/file")
            .header("content-type", "multipart/form-data; boundary=b")
            .body(Body::from(body))
            .expect("valid request");

        assert_drop_cancels(request, probe).await;
    }
}

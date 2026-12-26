//! API request and response types.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{ExtractionConfig, error::ErrorKind};

/// The upload size limits the API applies, 100 MB each by default.
///
/// No public function takes this type: building one changes nothing on a server. [`router`] and
/// [`serve`] take the limits from [`ServerConfig::max_request_body_bytes`] and
/// [`ServerConfig::max_multipart_field_bytes`], which [`ServerConfig::apply_env_overrides`] fills
/// from `XBERG_MAX_REQUEST_BODY_BYTES` and `XBERG_MAX_MULTIPART_FIELD_BYTES`.
///
/// [`router`]: super::router()
/// [`serve`]: super::serve
/// [`ServerConfig::max_request_body_bytes`]: crate::ServerConfig::max_request_body_bytes
/// [`ServerConfig::max_multipart_field_bytes`]: crate::ServerConfig::max_multipart_field_bytes
/// [`ServerConfig::apply_env_overrides`]: crate::ServerConfig::apply_env_overrides
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy)]
pub struct ApiSizeLimits {
    /// Maximum size of the entire request body in bytes.
    ///
    /// This applies to the total size of all uploaded files and form data
    /// in a single request. Default: 100 MB (104,857,600 bytes).
    pub max_request_body_bytes: usize,

    /// Maximum size of a single multipart field in bytes.
    ///
    /// This applies to individual files in a multipart upload.
    /// Default: 100 MB (104,857,600 bytes).
    pub max_multipart_field_bytes: usize,
}

impl Default for ApiSizeLimits {
    fn default() -> Self {
        Self {
            max_request_body_bytes: 100 * 1024 * 1024,
            max_multipart_field_bytes: 100 * 1024 * 1024,
        }
    }
}

impl ApiSizeLimits {
    /// Create new size limits with custom values.
    ///
    /// # Arguments
    ///
    /// * `max_request_body_bytes` - Maximum total request size in bytes
    /// * `max_multipart_field_bytes` - Maximum individual file size in bytes
    pub(crate) fn new(max_request_body_bytes: usize, max_multipart_field_bytes: usize) -> Self {
        Self {
            max_request_body_bytes,
            max_multipart_field_bytes,
        }
    }
}

/// Plugin status information in health response.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct PluginStatus {
    /// Number of registered OCR backends
    pub ocr_backends_count: usize,
    /// Names of registered OCR backends
    pub ocr_backends: Vec<String>,
    /// Number of registered document extractors
    pub extractors_count: usize,
    /// Number of registered post-processors
    pub post_processors_count: usize,
}

/// Health check response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct HealthResponse {
    /// Health status
    #[cfg_attr(feature = "api", schema(example = "healthy"))]
    pub status: String,
    /// API version
    #[cfg_attr(feature = "api", schema(example = "0.8.0"))]
    pub version: String,
    /// Plugin status (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub plugins: Option<PluginStatus>,
}

/// Machine-readable code of an [`ErrorResponse`].
///
/// An extraction failure reports [`ErrorKind::error_type`]; the codes from `unauthorized` on
/// belong to the HTTP layer and have no [`ErrorKind`].
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// A file system or I/O operation failed.
    Io,
    /// Document parsing failed.
    Parsing,
    /// An OCR engine failed.
    Ocr,
    /// The configuration or input was invalid.
    Validation,
    /// A cache read or write failed.
    Cache,
    /// An image manipulation failed.
    ImageProcessing,
    /// Serialization or deserialization failed.
    Serialization,
    /// An optional dependency is missing.
    MissingDependency,
    /// A plugin failed.
    Plugin,
    /// An internal lock was poisoned.
    LockPoisoned,
    /// The file format is not supported.
    UnsupportedFormat,
    /// The embedding pipeline failed.
    Embedding,
    /// The reranking pipeline failed.
    Reranking,
    /// Transcription failed.
    Transcription,
    /// The extraction exceeded its time limit.
    Timeout,
    /// The operation was cancelled.
    Cancelled,
    /// A security policy was violated.
    Security,
    /// An error that fits no other code.
    #[default]
    Other,
    /// A plugin registry is in use.
    RegistryBusy,
    /// The document is password protected.
    Encrypted,
    /// The async runtime or a worker task failed.
    AsyncRuntime,
    /// A model or inference engine failed.
    Inference,
    /// OCR failed on every page.
    #[serde(rename = "ocr_all_pages_failed")]
    AllPagesOcrFailed,
    /// A network request failed.
    Network,
    /// The API token is missing or invalid.
    Unauthorized,
    /// The route needs the admin token.
    Forbidden,
    /// The route, job or task does not exist.
    NotFound,
    /// The job state does not allow the request.
    Conflict,
    /// The request body exceeds the configured limit.
    PayloadTooLarge,
    /// The request exceeded its deadline.
    RequestTimeout,
    /// The server failed while handling the request.
    InternalPanic,
    /// The JSON body could not be read.
    InvalidJson,
    /// The multipart body could not be read.
    InvalidMultipart,
    /// The job queue is full.
    TooManyRequests,
    /// Every request slot is busy.
    ServiceUnavailable,
    /// The `Content-Type` is not accepted.
    UnsupportedMediaType,
    /// The route does not accept the method.
    MethodNotAllowed,
}

impl From<ErrorKind> for ErrorCode {
    fn from(kind: ErrorKind) -> Self {
        match kind {
            ErrorKind::Io => Self::Io,
            ErrorKind::Parsing => Self::Parsing,
            ErrorKind::Ocr => Self::Ocr,
            ErrorKind::Validation => Self::Validation,
            ErrorKind::Cache => Self::Cache,
            ErrorKind::ImageProcessing => Self::ImageProcessing,
            ErrorKind::Serialization => Self::Serialization,
            ErrorKind::MissingDependency => Self::MissingDependency,
            ErrorKind::Plugin => Self::Plugin,
            ErrorKind::LockPoisoned => Self::LockPoisoned,
            ErrorKind::UnsupportedFormat => Self::UnsupportedFormat,
            ErrorKind::Embedding => Self::Embedding,
            ErrorKind::Reranking => Self::Reranking,
            ErrorKind::Transcription => Self::Transcription,
            ErrorKind::Timeout => Self::Timeout,
            ErrorKind::Cancelled => Self::Cancelled,
            ErrorKind::Security => Self::Security,
            ErrorKind::Other => Self::Other,
            ErrorKind::RegistryBusy => Self::RegistryBusy,
            ErrorKind::Encrypted => Self::Encrypted,
            ErrorKind::AsyncRuntime => Self::AsyncRuntime,
            ErrorKind::Inference => Self::Inference,
            ErrorKind::AllPagesOcrFailed => Self::AllPagesOcrFailed,
            ErrorKind::Network => Self::Network,
        }
    }
}

/// Error response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ErrorResponse {
    /// Machine-readable error code
    pub code: ErrorCode,
    /// Error message
    #[cfg_attr(feature = "api", schema(example = "Validation error: Invalid input provided"))]
    pub message: String,
    /// The request's `x-request-id`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// API server state.
///
/// Holds the default extraction configuration loaded from config file
/// (via discovery or explicit path). Per-request configs override these defaults.
#[cfg_attr(alef, alef(skip))]
#[derive(Clone)]
pub struct ApiState {
    /// Default extraction configuration
    pub default_config: Arc<ExtractionConfig>,
    /// In-memory job store for async extraction polling.
    #[cfg(feature = "api")]
    pub job_store: Arc<super::jobs::JobStore>,
    /// Longest time, in seconds, an async job may run, copied from
    /// `ServerConfig::job_timeout_secs` when the router is built. A non-zero
    /// `extraction_timeout_secs` in the effective config applies only when it is shorter; `0`
    /// takes this value.
    #[cfg(feature = "api")]
    pub job_timeout_secs: u64,
    /// Whether callers may read server-local paths and `file://` URIs, copied from
    /// `ServerConfig::allow_local_uri_inputs`.
    pub allow_local_uri_inputs: bool,
    /// Copied from `ServerConfig::allow_caller_llm_env_credentials`.
    pub allow_caller_llm_env_credentials: bool,
    /// Prometheus registry backing `GET /admin/metrics`.
    ///
    /// Installed by [`crate::telemetry::init_prometheus`] as the global OTel meter
    /// provider before this state is constructed — see `router_with_readiness`.
    #[cfg(feature = "prometheus")]
    pub prometheus_registry: prometheus::Registry,
}

/// Response from `POST /v2/extract-async`: a job identifier the client polls.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct AsyncJobResponse {
    /// Unique ID to pass to `GET /v2/jobs/{job_id}`.
    pub job_id: String,
}

/// The state of an async extraction job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// The job has been accepted but not yet started.
    Pending,
    /// The job is currently being processed.
    Running,
    /// The job completed successfully.
    Completed,
    /// The job terminated with an error.
    Failed,
    /// The job was cancelled via `DELETE /v2/jobs/{job_id}`.
    Cancelled,
}

/// The status of an async extraction job returned by `GET /v2/jobs/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct JobStatus {
    /// Unique identifier of the job.
    pub job_id: String,
    /// Current lifecycle state of the job.
    pub state: JobState,
    /// ISO 8601 timestamp when the job was created.
    pub created_at: String,
    /// ISO 8601 timestamp of the last state change.
    pub updated_at: String,
    /// The extraction result, present only when `state == completed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    /// Error message, present only when `state == failed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Machine-readable code of `error`, as [`ErrorResponse::code`] reports it for the same
    /// failure of a synchronous request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "api", schema(nullable = false))]
    pub error_code: Option<ErrorCode>,
}

/// Response from `GET /v2/jobs/{job_id}`.
pub type JobStatusResponse = JobStatus;

/// Cache statistics response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CacheStatsResponse {
    /// Cache directory path. The server leaves it empty and omits it from `GET /admin/cache/stats`
    /// so clients do not learn its filesystem layout.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub directory: String,
    /// Total number of cache files
    pub total_files: usize,
    /// Total cache size in MB
    pub total_size_mb: f64,
    /// Available disk space in MB
    pub available_space_mb: f64,
    /// Age of oldest file in days
    pub oldest_file_age_days: f64,
    /// Age of newest file in days
    pub newest_file_age_days: f64,
}

/// Xberg-managed cache clear response.
///
/// Shared Hugging Face Hub cache files are not included in this operation.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct CacheClearResponse {
    /// Xberg-managed cache directory path. The server leaves it empty and omits it from
    /// `DELETE /admin/cache/clear` so clients do not learn its filesystem layout.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub directory: String,
    /// Number of files removed
    pub removed_files: usize,
    /// Space freed in MB
    pub freed_mb: f64,
}

/// Version response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct VersionResponse {
    /// Xberg version string
    #[cfg_attr(feature = "api", schema(example = "0.8.0"))]
    pub version: String,
}

/// MIME type detection response.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DetectResponse {
    /// Detected MIME type
    #[cfg_attr(feature = "api", schema(example = "application/pdf"))]
    pub mime_type: String,
    /// Original filename (if provided)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
}

/// Model manifest entry for cache management.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ManifestEntryResponse {
    /// The model family that loads the file
    #[cfg_attr(feature = "api", schema(value_type = String, example = "paddle_ocr"))]
    pub family: crate::models::ModelFamily,
    /// Upstream repository, as `<owner>/<name>` on the host named by `source_url`
    pub repo: String,
    /// Pinned revision or release tag of `repo`
    pub revision: String,
    /// Path of the file relative to its upstream repository (see `source_url`)
    #[cfg_attr(feature = "api", schema(example = "v2/classifiers/PP-LCNet_x1_0_doc_ori.onnx"))]
    pub relative_path: String,
    /// SHA256 checksum of the model file
    pub sha256: String,
    /// Expected file size in bytes
    pub size_bytes: u64,
    /// URL the file is downloaded from
    pub source_url: String,
}

/// Model manifest response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct ManifestResponse {
    /// Xberg version
    #[cfg_attr(feature = "api", schema(example = "0.8.0"))]
    pub xberg_version: String,
    /// Total size of all models in bytes
    pub total_size_bytes: u64,
    /// Number of models in the manifest
    pub model_count: usize,
    /// Individual model entries
    pub models: Vec<ManifestEntryResponse>,
}

/// Cache warm request.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct WarmRequest {
    /// Download all embedding model presets
    #[serde(default)]
    pub all_embeddings: bool,
    /// Specific embedding model preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
    /// Download every reranker model preset
    #[serde(default)]
    pub all_reranker_models: bool,
    /// Specific reranker preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reranker_model: Option<String>,
    /// Download every sparse embedding model preset
    #[serde(default)]
    pub all_sparse_embedding_models: bool,
    /// Specific sparse embedding preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sparse_embedding_model: Option<String>,
    /// Download every late-interaction model preset
    #[serde(default)]
    pub all_late_interaction_models: bool,
    /// Specific late-interaction preset to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub late_interaction_model: Option<String>,
    /// Download every Whisper transcription model
    #[serde(default)]
    pub all_whisper_models: bool,
    /// Specific Whisper model to download: tiny, base, small, medium or large_v3
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whisper_model: Option<String>,
    /// Download the default GLiNER NER model
    #[serde(default)]
    pub ner: bool,
    /// Download every known GLiNER NER model
    #[serde(default)]
    pub all_ner_models: bool,
    /// Specific GLiNER NER model alias or catalog id to download
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ner_model: Option<String>,
}

/// Cache warm response.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct WarmResponse {
    /// Xberg-managed cache directory used. The server leaves it empty and omits it from
    /// `POST /admin/cache/warm` so clients do not learn its filesystem layout.
    ///
    /// Hugging Face artifacts remain in the standard HF cache.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cache_dir: String,
    /// Models that were downloaded
    pub downloaded: Vec<String>,
    /// Models that were already cached
    pub already_cached: Vec<String>,
}

/// OpenWebUI "External" engine response format.
///
/// Returned by `PUT /process` for the OpenWebUI external document loader.
#[cfg(feature = "api-compat")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct OpenWebDocumentResponse {
    /// Extracted text content
    pub page_content: String,
    /// Document metadata
    pub metadata: OpenWebDocumentMetadata,
}

/// Metadata for the OpenWebUI external document loader response.
#[cfg(feature = "api-compat")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct OpenWebDocumentMetadata {
    /// Original filename
    #[cfg_attr(feature = "api", schema(example = "document.pdf"))]
    pub source: String,
}

/// Docling-compatible task status response.
///
/// Returned by `POST /v1/convert/file/async` and `GET /v1/status/poll/{task_id}`.
#[cfg(feature = "api-compat")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DoclingTaskStatusResponse {
    /// Task identifier used to poll status and fetch the result
    pub task_id: String,
    /// Task kind, matching docling-serve's `convert` task type
    #[cfg_attr(feature = "api", schema(example = "convert"))]
    pub task_type: String,
    /// Task status: `pending`, `started`, `success` or `failure`
    #[cfg_attr(feature = "api", schema(example = "pending"))]
    pub task_status: String,
    /// Queue position while the task waits for an execution slot
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_position: Option<u64>,
    /// Failure message when `task_status` is `failure`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

/// OpenWebUI "Docling" engine response format.
///
/// Returned by `POST /v1/convert/file` and `GET /v1/result/{task_id}` for docling-serve compatibility.
#[cfg(feature = "api-compat")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DoclingCompatResponse {
    /// Converted document content
    pub document: DoclingCompatDocument,
    /// Processing status
    #[cfg_attr(feature = "api", schema(example = "success"))]
    pub status: String,
    /// Errors reported when `status` is `failure`; omitted on success
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<DoclingCompatError>,
}

/// A failure reported in a docling-serve-compatible response.
#[cfg(feature = "api-compat")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DoclingCompatError {
    /// Human-readable failure message
    #[cfg_attr(feature = "api", schema(example = "conversion failed"))]
    pub error_message: String,
}

/// Document content in the docling-serve response format.
#[cfg(feature = "api-compat")]
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "api", derive(utoipa::ToSchema))]
pub struct DoclingCompatDocument {
    /// Markdown content of the converted document
    pub md_content: String,
}

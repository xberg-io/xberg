//! Lightweight, serializable Temporal workflow & activity contracts.
//!
//! No raw document bytes or embedded image payloads ever cross Temporal's gRPC boundary:
//! every payload here contains only control metadata and S3/MinIO object references.

use serde::{Deserialize, Serialize};
use xberg::core::config::ExtractionConfig;
use xberg::core::pipeline::stages::{EmbeddedImageOcrSummary, IngestPlan};

use crate::config::TaskQueueConfig;
use crate::snapshot::OffloadedImageRef;

/// Coarse stage reported by Temporal Workflow Queries (`get_progress`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStage {
    Queued,
    Ingesting,
    Extracting,
    ProcessingImages,
    PostProcessing,
    StructuredLlm,
    Finalizing,
    Completed,
    Failed,
    Cancelled,
}

/// Live status snapshot returned by the `get_progress` Temporal workflow query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowProgressState {
    /// Current pipeline stage.
    pub stage: WorkflowStage,
    /// Detected or declared MIME type once known.
    pub mime_type: Option<String>,
    /// BLAKE3 digest of raw input bytes once known.
    pub content_hash: Option<String>,
    /// Whether the extraction satisfied from S3 cache.
    pub cache_hit: bool,
    /// S3 URI of final result once completed.
    pub result_s3_uri: Option<String>,
    /// Last status or error detail message.
    pub message: Option<String>,
}

impl Default for WorkflowProgressState {
    fn default() -> Self {
        Self {
            stage: WorkflowStage::Queued,
            mime_type: None,
            content_hash: None,
            cache_hit: false,
            result_s3_uri: None,
            message: None,
        }
    }
}

/// Input to [`crate::workflows::DocumentExtractionWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionWorkflowInput {
    /// S3 URI (`s3://bucket/key`) or bucket-relative key holding raw input bytes.
    pub input_s3_uri: String,
    /// Optional caller-declared MIME type (sniffed if omitted or generic).
    pub declared_mime: Option<String>,
    /// Optional original filename (for metadata/diagnostics).
    pub filename: Option<String>,
    /// Full Xberg extraction configuration (runtime-only `cancel_token` is skipped by serde).
    pub config: ExtractionConfig,
    /// Optional explicit PDF layout page selection (1-based).
    pub layout_pages: Option<Vec<u32>>,
    /// Task queue names for routing stages across worker pools.
    #[serde(default)]
    pub queues: TaskQueueConfig,
}

/// Output of [`crate::workflows::DocumentExtractionWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionWorkflowOutput {
    /// Workflow execution ID.
    pub workflow_id: String,
    /// S3 URI (`s3://bucket/results/{wf_id}/result.json`) holding the final `ExtractionResult`.
    pub result_s3_uri: String,
    /// Whether the result came directly from the S3 content-addressed cache.
    pub cache_hit: bool,
    /// Validated MIME type of the document.
    pub mime_type: String,
    /// BLAKE3 hex digest of the raw input bytes.
    pub content_hash: String,
    /// Number of non-fatal processing warnings recorded.
    pub warnings_count: usize,
}

/// One item in a [`BatchExtractionWorkflowInput`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchDocumentItem {
    /// S3 URI (`s3://bucket/key`) or bucket-relative key for this document.
    pub input_s3_uri: String,
    /// Optional declared MIME type.
    pub declared_mime: Option<String>,
    /// Optional original filename.
    pub filename: Option<String>,
    /// Optional per-item config override (falls back to batch default config when `None`).
    pub config_override: Option<ExtractionConfig>,
    /// Optional per-item PDF layout pages.
    pub layout_pages: Option<Vec<u32>>,
}

/// Input to [`crate::workflows::BatchExtractionWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchExtractionWorkflowInput {
    /// Documents to extract in parallel child workflows.
    pub items: Vec<BatchDocumentItem>,
    /// Default extraction configuration applied to items without an override.
    pub config: ExtractionConfig,
    /// Maximum number of child workflows executed concurrently (default: 16).
    #[serde(default = "default_batch_concurrency")]
    pub max_concurrency: usize,
    /// Task queue routing configuration.
    #[serde(default)]
    pub queues: TaskQueueConfig,
}

const fn default_batch_concurrency() -> usize {
    16
}

/// Outcome of one item inside a batch workflow.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemOutcome {
    /// Zero-based index in the input list.
    pub index: usize,
    /// Child workflow ID.
    pub workflow_id: String,
    /// Result metadata on success.
    pub output: Option<ExtractionWorkflowOutput>,
    /// Error message on failure (a single item failure does not abort the whole batch).
    pub error: Option<String>,
}

/// Live progress snapshot returned by `BatchExtractionWorkflow::get_progress`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BatchProgressState {
    /// Total documents in this batch.
    pub total: usize,
    /// Completed documents so far (succeeded + failed).
    pub completed: usize,
    /// Succeeded count.
    pub succeeded: usize,
    /// Failed count.
    pub failed: usize,
}

/// Final output of [`crate::workflows::BatchExtractionWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchExtractionWorkflowOutput {
    /// Parent batch workflow ID.
    pub workflow_id: String,
    /// Per-item outcomes in original input order.
    pub items: Vec<BatchItemOutcome>,
    /// Total items succeeded.
    pub succeeded: usize,
    /// Total items failed.
    pub failed: usize,
}

// ---------------------------------------------------------------------------
// Activity DTOs (lightweight S3 pointers only)
// ---------------------------------------------------------------------------

/// Input to Activity 1: `ingest_and_plan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestPlanActivityInput {
    pub workflow_id: String,
    pub input_s3_uri: String,
    pub declared_mime: Option<String>,
    pub config: ExtractionConfig,
}

/// Output of Activity 1: `ingest_and_plan`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestPlanActivityOutput {
    pub plan: IngestPlan,
    /// Populated when a valid cached `ExtractionResult` was already present in S3
    /// and copied/materialized to `results/{workflow_id}/result.json`.
    pub cached_result_s3_uri: Option<String>,
    /// Warnings count on cached result if hit.
    pub cached_warnings_count: usize,
}

/// Input to Activity 2: `extract_format`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractFormatActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub input_s3_uri: String,
    pub mime_type: String,
    pub config: ExtractionConfig,
    pub layout_pages: Option<Vec<u32>>,
}

/// Output of Activity 2: `extract_format`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractFormatActivityOutput {
    /// S3 key holding the compressed [`crate::snapshot::PipelineSnapshot`].
    pub snapshot_s3_key: String,
    /// Whether Stage 3 (`process_embedded_images`) needs to run.
    pub needs_embedded_image_ocr: bool,
    /// Offloaded embedded image refs stored in S3.
    pub offloaded_images: Vec<OffloadedImageRef>,
    /// Element count extracted (for diagnostics/telemetry).
    pub element_count: usize,
}

/// Input to Activity 3: `process_embedded_images`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedImageOcrActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub snapshot_s3_key: String,
    pub config: ExtractionConfig,
}

/// Output of Activity 3: `process_embedded_images`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedImageOcrActivityOutput {
    /// S3 key holding the updated [`crate::snapshot::PipelineSnapshot`].
    pub snapshot_s3_key: String,
    pub summary: EmbeddedImageOcrSummary,
}

/// Input to Activity 4: `postprocess_redact_render`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostProcessActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub snapshot_s3_key: String,
    pub config: ExtractionConfig,
}

/// Output of Activity 4: `postprocess_redact_render`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostProcessActivityOutput {
    /// S3 key holding compressed `PostProcessStageOutput`.
    pub postprocess_s3_key: String,
    /// Byte length of redacted plain-text content.
    pub content_len: usize,
}

/// Input to Activity 5: `structured_llm_extract`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredLlmActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub postprocess_s3_key: String,
    pub config: ExtractionConfig,
}

/// Output of Activity 5: `structured_llm_extract`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredLlmActivityOutput {
    /// S3 key holding compressed `StructuredLlmStageOutput`.
    pub llm_output_s3_key: String,
    pub has_structured_output: bool,
}

/// Input to Activity 6: `chunk_embed_finalize`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinalizeActivityInput {
    pub workflow_id: String,
    pub postprocess_s3_key: String,
    pub llm_output_s3_key: Option<String>,
    pub cache_key: String,
    pub cacheable: bool,
    pub config: ExtractionConfig,
}

/// Output of Activity 6: `chunk_embed_finalize`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinalizeActivityOutput {
    /// Full `s3://bucket/results/{wf_id}/result.json` URI.
    pub result_s3_uri: String,
    pub warnings_count: usize,
    pub chunks_count: usize,
}

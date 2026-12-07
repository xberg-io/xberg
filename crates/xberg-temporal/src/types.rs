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
    FetchingUrl,
    UnpackingArchive,
    Extracting,
    ProcessingImages,
    MergingResults,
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
    /// Archive preparation created by the parent under the shared decompression budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_plan_s3_key: Option<String>,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[doc(hidden)]
pub enum SpecializedExtraction {
    ExternalRedaction {
        findings: Vec<xberg::core::config::ExternalRedactionFinding>,
        offset_encoding: xberg::core::config::RedactionOffsetEncoding,
        max_findings: Option<u32>,
    },
    LayoutRegionText {
        pages: Vec<u32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[doc(hidden)]
pub struct SpecializedWorkflowInput {
    pub document: ExtractionWorkflowInput,
    pub extraction: SpecializedExtraction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SpecializedActivityInput {
    pub workflow_id: String,
    pub request: SpecializedWorkflowInput,
}

/// One item in a [`BatchExtractionWorkflowInput`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchDocumentItem {
    /// S3 URI, bucket-relative key, or an HTTP(S) URL to ingest.
    pub input_s3_uri: String,
    /// Optional declared MIME type.
    pub declared_mime: Option<String>,
    /// Optional original filename.
    pub filename: Option<String>,
    /// Optional per-item config override (falls back to batch default config when `None`).
    pub config_override: Option<ExtractionConfig>,
    /// Optional per-item PDF layout pages.
    pub layout_pages: Option<Vec<u32>>,
    /// A staging error for an input at this position. Other items still run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_error: Option<String>,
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

pub(crate) fn is_http_url(uri: &str) -> bool {
    uri.starts_with("https://") || uri.starts_with("http://")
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
    /// Result metadata for an HTTP(S) item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_output: Option<UrlIngestionWorkflowOutput>,
    /// Error message on failure (a single item failure does not abort the whole batch).
    pub error: Option<String>,
}

impl BatchItemOutcome {
    pub(crate) fn result_uri(&self) -> Option<&str> {
        self.output
            .as_ref()
            .map(|output| output.result_s3_uri.as_str())
            .or_else(|| self.url_output.as_ref().map(|output| output.result_s3_uri.as_str()))
    }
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
    /// Aggregated result written by the batch workflow, absent on older runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_s3_uri: Option<String>,
}

/// Inputs for persisting a batch's aggregated extraction result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MergeBatchActivityInput {
    pub workflow_id: String,
    pub items: Vec<BatchItemOutcome>,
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
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub layout_pages: Option<Vec<u32>>,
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
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub expected_content_hash: Option<String>,
    #[serde(default)]
    pub pdf_layout_s3_keys: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PdfLayoutRangeActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub input_s3_uri: String,
    pub expected_content_hash: String,
    pub config: ExtractionConfig,
    pub first_page: u32,
    pub last_page: u32,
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
    #[serde(default)]
    pub image_jobs: Vec<EmbeddedRasterJob>,
}

/// One unique embedded raster and the positions where its OCR result is used.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedRasterJob {
    pub positions: Vec<usize>,
    pub image_s3_key: String,
    pub format: String,
    pub source_is_pdf: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EmbeddedRasterActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub job: EmbeddedRasterJob,
    pub config: ExtractionConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct EmbeddedRasterOutcome {
    pub positions: Vec<usize>,
    pub patch_s3_key: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MergeEmbeddedRastersInput {
    pub workflow_id: String,
    pub run_id: String,
    pub snapshot_s3_key: String,
    pub rasters: Vec<EmbeddedRasterOutcome>,
    pub config: ExtractionConfig,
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

// ---------------------------------------------------------------------------
// URL Ingestion & Web Crawling Workflow / Activity DTOs
// ---------------------------------------------------------------------------

/// One fetched page or downloaded document staged into S3/MinIO by `xberg.fetch_url`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedUrlItem {
    /// S3 URI (`s3://bucket/inputs/{blake3}`) holding the fetched page/document bytes.
    pub input_s3_uri: String,
    /// Detected/reported MIME type.
    pub mime_type: Option<String>,
    /// Optional filename for downloaded documents.
    pub filename: Option<String>,
    /// Source URL this item originated from.
    pub source_url: String,
    /// `true` when downloaded as a non-HTML document.
    pub is_downloaded_document: bool,
    /// HTTP status code if available.
    pub status_code: Option<u16>,
}

/// Input to [`crate::workflows::UrlIngestionWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrlIngestionWorkflowInput {
    /// Target `http://` or `https://` URL to scrape or crawl.
    pub url: String,
    /// Full extraction + URL/crawl configuration.
    pub config: ExtractionConfig,
    /// Max concurrent child document workflows (default: 16).
    #[serde(default = "default_batch_concurrency")]
    pub max_concurrency: usize,
    /// Task queue routing configuration.
    #[serde(default)]
    pub queues: TaskQueueConfig,
}

/// Output of [`crate::workflows::UrlIngestionWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrlIngestionWorkflowOutput {
    /// Workflow ID.
    pub workflow_id: String,
    /// S3 URI holding the aggregated [`xberg::core::config::ExtractionResult`].
    pub result_s3_uri: String,
    /// Number of child items succeeded.
    pub succeeded: usize,
    /// Number of child items failed.
    pub failed: usize,
}

/// Input to Activity `xberg.fetch_url`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchUrlActivityInput {
    pub url: String,
    pub config: ExtractionConfig,
}

/// Output of Activity `xberg.fetch_url`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchUrlActivityOutput {
    pub items: Vec<StagedUrlItem>,
    pub crawl_final_urls: Vec<String>,
    pub crawl_redirect_count: usize,
    pub crawl_unique_normalized_urls: Vec<String>,
    pub pages_crawled: usize,
    pub documents_downloaded: usize,
    pub crawl_error: Option<String>,
}

/// Outcome of one child document extracted from a URL crawl/scrape.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrlChildOutcome {
    pub index: usize,
    pub source_url: String,
    pub is_downloaded_document: bool,
    pub status_code: Option<u16>,
    pub result_s3_uri: Option<String>,
    pub error: Option<String>,
}

/// Input to Activity `xberg.merge_url_results`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeUrlResultsActivityInput {
    pub workflow_id: String,
    pub source_url: String,
    pub children: Vec<UrlChildOutcome>,
    pub crawl_final_urls: Vec<String>,
    pub crawl_redirect_count: usize,
    pub crawl_unique_normalized_urls: Vec<String>,
    pub pages_crawled: usize,
    pub documents_downloaded: usize,
    pub crawl_error: Option<String>,
}

/// Output of Activity `xberg.merge_url_results`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeUrlResultsActivityOutput {
    pub result_s3_uri: String,
    pub succeeded: usize,
    pub failed: usize,
}

// ---------------------------------------------------------------------------
// Recursive Archive Fan-Out Activity DTOs
// ---------------------------------------------------------------------------

/// One unpacked archive entry staged to S3/MinIO for child-workflow fan-out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedArchiveEntry {
    /// Entry path inside the archive.
    pub path: String,
    /// Detected MIME type.
    pub mime_type: String,
    /// S3 URI (`s3://bucket/inputs/{blake3}`) holding the decompressed bytes.
    pub input_s3_uri: String,
    #[serde(default)]
    pub archive_plan_s3_key: Option<String>,
    #[serde(default)]
    pub preparation_error: Option<String>,
}

/// Input to Activity `xberg.unpack_archive`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnpackArchiveActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub input_s3_uri: String,
    pub mime_type: String,
    pub config: ExtractionConfig,
    #[serde(default)]
    pub expected_content_hash: Option<String>,
    #[serde(default)]
    pub prepared_archive_s3_key: Option<String>,
    #[serde(default)]
    pub prepare_archive_tree: bool,
}

/// Output of Activity `xberg.unpack_archive`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnpackArchiveActivityOutput {
    /// S3 key of the parent archive skeleton `PipelineSnapshot`.
    pub skeleton_snapshot_s3_key: String,
    /// Extractable archive members staged in S3/MinIO.
    pub entries: Vec<StagedArchiveEntry>,
}

/// Child workflow outcome for one archive member.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveChildOutcome {
    pub path: String,
    pub mime_type: String,
    pub result_s3_uri: Option<String>,
    pub error: Option<String>,
}

/// Input to Activity `xberg.merge_archive_children`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeArchiveChildrenActivityInput {
    pub workflow_id: String,
    pub run_id: String,
    pub skeleton_snapshot_s3_key: String,
    pub children: Vec<ArchiveChildOutcome>,
    #[serde(default)]
    pub max_child_output_bytes: Option<usize>,
}

/// Output of Activity `xberg.merge_archive_children`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeArchiveChildrenActivityOutput {
    /// S3 key of the merged `PipelineSnapshot` ready for Stage 4 post-processing.
    pub snapshot_s3_key: String,
    pub children_merged: usize,
}

// ---------------------------------------------------------------------------
// Standalone Chunk & Embed Workflow / Activity DTOs
// ---------------------------------------------------------------------------

/// Input to [`crate::workflows::ChunkTextWorkflow`] & Activity `xberg.chunk_text`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkTextWorkflowInput {
    /// S3 URI holding the UTF-8 text to chunk.
    pub text_s3_uri: String,
    /// JSON-serialized [`xberg::ChunkingConfig`] (opaque to keep feature gating clean).
    pub chunking_config_json: serde_json::Value,
    #[serde(default)]
    pub queues: TaskQueueConfig,
}

/// Output of [`crate::workflows::ChunkTextWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkTextWorkflowOutput {
    /// S3 URI holding JSON array of chunk strings.
    pub chunks_s3_uri: String,
    pub chunk_count: usize,
}

/// Input to [`crate::workflows::EmbedTextWorkflow`] & Activity `xberg.embed_texts`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedTextWorkflowInput {
    /// S3 URI holding JSON array of strings to embed.
    pub texts_s3_uri: String,
    /// JSON-serialized [`xberg::EmbeddingConfig`].
    pub embedding_config_json: serde_json::Value,
    #[serde(default)]
    pub queues: TaskQueueConfig,
}

/// Output of [`crate::workflows::EmbedTextWorkflow`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbedTextWorkflowOutput {
    /// S3 URI holding JSON `Vec<Vec<f32>>` embeddings.
    pub embeddings_s3_uri: String,
    pub count: usize,
    pub dimensions: usize,
}

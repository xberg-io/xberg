//! External distributed pipeline executor seam (implemented by `xberg-temporal`).
//!
//! When installed via [`set_global_pipeline_executor`], all extraction entrypoints
//! (`Engine::extract`, `Engine::extract_batch`, REST API, MCP server, and CLI)
//! route exclusively through the Temporal workflow + S3/MinIO pipeline.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use parking_lot::RwLock;

use crate::Result;
use crate::core::config::{ExtractInput, ExtractInputWithOptions, ExtractionConfig, ExtractionResult};

/// Delivery options for an asynchronous extraction job.
#[derive(Debug, Clone, Copy, Default)]
pub struct AsyncExtractionOptions {
    /// Whole-job deadline, including time waiting for a worker.
    pub timeout_secs: Option<u64>,
    /// Whether job results should include raw image bytes.
    pub include_image_data: bool,
}

/// Status of an externally orchestrated extraction job (e.g. Temporal workflow).
#[derive(Debug, Clone)]
pub struct ExternalJobStatus {
    /// Workflow / job identifier.
    pub job_id: String,
    /// Lifecycle state: `"pending"`, `"running"`, `"completed"`, `"failed"`, or `"cancelled"`.
    pub state: String,
    /// Optional granular stage label (e.g. `"extracting"`, `"structured_llm"`).
    pub stage: Option<String>,
    /// RFC3339 timestamp when job was created (or queried if unavailable).
    pub created_at: String,
    /// RFC3339 timestamp of latest update.
    pub updated_at: String,
    /// Hydrated extraction result when `state == "completed"` and requested.
    pub result: Option<ExtractionResult>,
    /// Error message when `state == "failed"`.
    pub error: Option<String>,
    /// Requested image byte delivery policy for this job.
    pub include_image_data: bool,
}

/// Outcome of a cooperative cancellation request on an external job.
#[derive(Debug, Clone)]
pub enum ExternalCancelOutcome {
    /// Cancellation request was accepted.
    Cancelled(ExternalJobStatus),
    /// Job already reached a terminal state and cannot be cancelled.
    Conflict(ExternalJobStatus),
    /// Job ID was not found.
    NotFound,
}

/// Trait implemented by distributed orchestrators (specifically `xberg-temporal`)
/// to execute Xberg document extractions and manage durable async jobs.
#[async_trait]
pub trait PipelineExecutor: Send + Sync + 'static {
    /// Extract a single input (raw bytes, local file staged to S3, or `s3://` URI)
    /// and await its final [`ExtractionResult`].
    async fn extract_single(&self, input: ExtractInput, config: &ExtractionConfig) -> Result<ExtractionResult>;

    /// Extract a batch of inputs with optional per-input overrides and await the
    /// combined [`ExtractionResult`].
    async fn extract_batch(
        &self,
        inputs: Vec<ExtractInputWithOptions>,
        config: &ExtractionConfig,
    ) -> Result<ExtractionResult>;

    /// Submit one or more inputs asynchronously and return the durable workflow/job ID.
    async fn submit_async(&self, inputs: Vec<ExtractInputWithOptions>, config: &ExtractionConfig) -> Result<String>;

    /// Submit with transport-specific delivery options and a whole-job deadline.
    async fn submit_async_with_options(
        &self,
        inputs: Vec<ExtractInputWithOptions>,
        config: &ExtractionConfig,
        options: AsyncExtractionOptions,
    ) -> Result<String> {
        let mut config = config.clone();
        config.extraction_timeout_secs = options.timeout_secs.or(config.extraction_timeout_secs);
        self.submit_async(inputs, &config).await
    }

    /// Extract a single input with explicit 1-based PDF layout page selection.
    async fn extract_with_layout_pages(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        pages: Vec<u32>,
    ) -> Result<ExtractionResult>;

    /// Extract a PDF and return source-proven layout-region text.
    #[cfg(all(feature = "pdf", feature = "layout-detection"))]
    async fn extract_with_layout_region_text(
        &self,
        _input: ExtractInput,
        _config: &ExtractionConfig,
        _pages: Vec<u32>,
    ) -> Result<crate::engine::LayoutRegionTextExtraction> {
        Err(crate::XbergError::validation(
            "the pipeline executor does not support layout-region text",
        ))
    }

    /// Extract bytes with request-scoped redaction findings.
    #[cfg(feature = "redaction")]
    async fn extract_with_external_redaction(
        &self,
        _input: ExtractInput,
        _config: &ExtractionConfig,
        _findings: Vec<crate::core::config::ExternalRedactionFinding>,
        _offset_encoding: crate::core::config::RedactionOffsetEncoding,
        _max_findings: Option<u32>,
    ) -> Result<ExtractionResult> {
        Err(crate::XbergError::validation(
            "the pipeline executor does not support external redaction findings",
        ))
    }

    /// Query the durable status of an async job (optionally downloading the result).
    async fn get_job_status(&self, job_id: &str, include_result: bool) -> Result<Option<ExternalJobStatus>>;

    /// Request cooperative cancellation of a pending or running async job.
    async fn cancel_job(&self, job_id: &str) -> Result<ExternalCancelOutcome>;

    /// Return `(total_files, total_size_mb)` for the distributed S3/MinIO cache.
    async fn cache_stats(&self) -> Result<(usize, f64)>;

    /// Clear the distributed S3/MinIO cache, returning `(removed_files, freed_mb)`.
    async fn cache_clear(&self) -> Result<(usize, f64)>;

    /// Split text into chunks via Temporal (`ChunkTextWorkflow`).
    async fn chunk_text(&self, text: String, config_json: serde_json::Value) -> Result<Vec<String>>;

    /// Compute embeddings for texts via Temporal (`EmbedTextWorkflow`).
    async fn embed_texts(&self, texts: Vec<String>, config_json: serde_json::Value) -> Result<Vec<Vec<f32>>>;
}

static GLOBAL_EXECUTOR: OnceLock<RwLock<Option<Arc<dyn PipelineExecutor>>>> = OnceLock::new();

fn executor_slot() -> &'static RwLock<Option<Arc<dyn PipelineExecutor>>> {
    GLOBAL_EXECUTOR.get_or_init(|| RwLock::new(None))
}

/// Install the process-wide [`PipelineExecutor`] (typically `xberg_temporal::XbergTemporalClient`).
pub fn set_global_pipeline_executor(executor: Arc<dyn PipelineExecutor>) {
    *executor_slot().write() = Some(executor);
}

/// Clear the process-wide [`PipelineExecutor`] (primarily for tests).
pub fn clear_global_pipeline_executor() {
    *executor_slot().write() = None;
}

/// Return the currently installed process-wide [`PipelineExecutor`], if any.
pub fn global_pipeline_executor() -> Option<Arc<dyn PipelineExecutor>> {
    executor_slot().read().clone()
}

//! High-level Temporal client for submitting, awaiting, querying, and cancelling
//! Xberg extraction workflows (used by REST API, CLI, and MCP server).

use std::str::FromStr;
use std::sync::Arc;

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, TlsOptions, Url, WorkflowCancelOptions,
    WorkflowDescribeOptions, WorkflowExecutionStatus, WorkflowGetResultOptions, WorkflowQueryOptions,
    WorkflowStartOptions,
};
use uuid::Uuid;
use xberg::core::config::{ExtractionConfig, ExtractionResult};

use crate::config::{RuntimeConfig, TaskQueueConfig, TemporalConfig};
use crate::error::{TemporalPipelineError, TemporalResult};
use crate::storage::{BlobStore, ObjectStoreBlobStore};
use crate::types::{
    BatchDocumentItem, BatchExtractionWorkflowInput, BatchExtractionWorkflowOutput, ExtractionWorkflowInput,
    ExtractionWorkflowOutput, WorkflowProgressState, WorkflowStage,
};
use crate::workflows::{BatchExtractionWorkflow, DocumentExtractionWorkflow};

/// Normalized status of a Temporal extraction workflow job (for REST `GET /jobs/{id}`,
/// CLI polling, and MCP status tools).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalJobStatus {
    /// Temporal workflow ID.
    pub job_id: String,
    /// High-level execution state (`pending`, `running`, `completed`, `failed`, `cancelled`).
    pub state: String,
    /// Granular pipeline stage from the `get_progress` workflow query, if available.
    pub stage: Option<WorkflowStage>,
    /// Detected MIME type once known.
    pub mime_type: Option<String>,
    /// BLAKE3 input digest once known.
    pub content_hash: Option<String>,
    /// Whether the workflow served a cached result.
    pub cache_hit: bool,
    /// S3 URI of the persisted `ExtractionResult` once completed.
    pub result_s3_uri: Option<String>,
    /// Hydrated extraction result when completed and requested.
    pub result: Option<ExtractionResult>,
    /// Error or diagnostic message if failed.
    pub error: Option<String>,
}

/// Build a raw Temporal [`Client`] from [`TemporalConfig`].
pub async fn connect_temporal_client(cfg: &TemporalConfig) -> TemporalResult<Client> {
    let url = Url::from_str(&cfg.address).map_err(|e| {
        TemporalPipelineError::Config(format!("invalid TEMPORAL_ADDRESS '{}': {e}", cfg.address))
    })?;

    let conn_opts = ConnectionOptions::new(url)
        .maybe_tls_options(cfg.tls_enabled.then(TlsOptions::default))
        .maybe_api_key(cfg.api_key.clone())
        .build();

    let connection = Connection::connect(conn_opts)
        .await
        .map_err(|e| TemporalPipelineError::Temporal(format!("failed to connect to Temporal: {e}")))?;

    let client = Client::new(connection, ClientOptions::new(&cfg.namespace).build())
        .map_err(|e| TemporalPipelineError::Temporal(format!("failed to create Temporal client: {e}")))?;

    Ok(client)
}

/// Client facade pairing a Temporal [`Client`] with an S3/MinIO [`BlobStore`].
#[derive(Clone)]
pub struct XbergTemporalClient {
    client: Client,
    store: Arc<dyn BlobStore>,
    queues: TaskQueueConfig,
}

impl XbergTemporalClient {
    /// Connect to both Temporal and S3/MinIO using [`RuntimeConfig`].
    pub async fn connect(cfg: &RuntimeConfig) -> TemporalResult<Self> {
        let store: Arc<dyn BlobStore> = Arc::new(ObjectStoreBlobStore::from_s3_config(&cfg.storage)?);
        let client = connect_temporal_client(&cfg.temporal).await?;
        Ok(Self {
            client,
            store,
            queues: cfg.temporal.queues.clone(),
        })
    }

    /// Connect using environment variables (`RuntimeConfig::from_env()`).
    pub async fn connect_from_env() -> TemporalResult<Self> {
        let cfg = RuntimeConfig::from_env()?;
        Self::connect(&cfg).await
    }

    /// Construct from already-initialized components.
    pub fn from_parts(client: Client, store: Arc<dyn BlobStore>, queues: TaskQueueConfig) -> Self {
        Self { client, store, queues }
    }

    /// Access the underlying Temporal client.
    pub fn temporal_client(&self) -> &Client {
        &self.client
    }

    /// Access the underlying S3/MinIO blob store.
    pub fn store(&self) -> &Arc<dyn BlobStore> {
        &self.store
    }

    /// Access the configured task queues.
    pub fn queues(&self) -> &TaskQueueConfig {
        &self.queues
    }

    /// Stage raw uploaded bytes into S3/MinIO (`inputs/{blake3}`) and start a
    /// [`DocumentExtractionWorkflow`]. Returns the workflow ID.
    pub async fn stage_and_start_extraction(
        &self,
        bytes: Bytes,
        filename: Option<String>,
        declared_mime: Option<String>,
        config: ExtractionConfig,
        layout_pages: Option<Vec<u32>>,
    ) -> TemporalResult<String> {
        let (obj_ref, _) = self.store.stage_input_bytes(bytes).await?;
        self.start_extraction_from_s3(obj_ref.to_s3_uri(), filename, declared_mime, config, layout_pages)
            .await
    }

    /// Start a [`DocumentExtractionWorkflow`] referencing an existing `s3://bucket/key` object.
    pub async fn start_extraction_from_s3(
        &self,
        input_s3_uri: String,
        filename: Option<String>,
        declared_mime: Option<String>,
        config: ExtractionConfig,
        layout_pages: Option<Vec<u32>>,
    ) -> TemporalResult<String> {
        // Validate S3 URI / bucket eagerly before scheduling a workflow.
        let _ = self.store.resolve_key(&input_s3_uri)?;

        let workflow_id = format!("xberg-extract-{}", Uuid::new_v4());
        let wf_input = ExtractionWorkflowInput {
            input_s3_uri,
            declared_mime,
            filename,
            config,
            layout_pages,
            queues: self.queues.clone(),
        };

        let opts = WorkflowStartOptions::new(self.queues.cpu.clone(), workflow_id.clone()).build();
        self.client
            .start_workflow(DocumentExtractionWorkflow::run, wf_input, opts)
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("failed to start extraction workflow: {e}")))?;

        Ok(workflow_id)
    }

    /// Stage raw bytes, start the workflow, wait for completion, and load the final
    /// [`ExtractionResult`] from S3/MinIO.
    pub async fn extract_bytes(
        &self,
        bytes: Bytes,
        filename: Option<String>,
        declared_mime: Option<String>,
        config: ExtractionConfig,
        layout_pages: Option<Vec<u32>>,
    ) -> TemporalResult<(String, ExtractionResult)> {
        let wf_id = self
            .stage_and_start_extraction(bytes, filename, declared_mime, config, layout_pages)
            .await?;
        let result = self.await_extraction_result(&wf_id).await?;
        Ok((wf_id, result))
    }

    /// Start a workflow from an existing `s3://` URI, wait for completion, and load
    /// the final [`ExtractionResult`] from S3/MinIO.
    pub async fn extract_from_s3(
        &self,
        input_s3_uri: String,
        filename: Option<String>,
        declared_mime: Option<String>,
        config: ExtractionConfig,
        layout_pages: Option<Vec<u32>>,
    ) -> TemporalResult<(String, ExtractionResult)> {
        let wf_id = self
            .start_extraction_from_s3(input_s3_uri, filename, declared_mime, config, layout_pages)
            .await?;
        let result = self.await_extraction_result(&wf_id).await?;
        Ok((wf_id, result))
    }

    /// Await completion of an existing [`DocumentExtractionWorkflow`] and download its
    /// [`ExtractionResult`] from S3/MinIO.
    pub async fn await_extraction_result(&self, workflow_id: &str) -> TemporalResult<ExtractionResult> {
        let handle = self
            .client
            .get_workflow_handle::<DocumentExtractionWorkflow>(workflow_id.to_string());
        let output: ExtractionWorkflowOutput = handle
            .get_result(WorkflowGetResultOptions::default())
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("workflow '{workflow_id}' failed: {e}")))?;
        self.load_result_from_s3(&output.result_s3_uri).await
    }

    /// Start a [`BatchExtractionWorkflow`] over already-staged or direct `s3://` items.
    pub async fn start_batch(
        &self,
        items: Vec<BatchDocumentItem>,
        config: ExtractionConfig,
        max_concurrency: usize,
    ) -> TemporalResult<String> {
        for item in &items {
            let _ = self.store.resolve_key(&item.input_s3_uri)?;
        }

        let workflow_id = format!("xberg-batch-{}", Uuid::new_v4());
        let wf_input = BatchExtractionWorkflowInput {
            items,
            config,
            max_concurrency: max_concurrency.max(1),
            queues: self.queues.clone(),
        };

        let opts = WorkflowStartOptions::new(self.queues.cpu.clone(), workflow_id.clone()).build();
        self.client
            .start_workflow(BatchExtractionWorkflow::run, wf_input, opts)
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("failed to start batch workflow: {e}")))?;

        Ok(workflow_id)
    }

    /// Await completion of a [`BatchExtractionWorkflow`].
    pub async fn await_batch_output(&self, workflow_id: &str) -> TemporalResult<BatchExtractionWorkflowOutput> {
        let handle = self
            .client
            .get_workflow_handle::<BatchExtractionWorkflow>(workflow_id.to_string());
        handle
            .get_result(WorkflowGetResultOptions::default())
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("batch workflow '{workflow_id}' failed: {e}")))
    }

    /// Query live status of a [`DocumentExtractionWorkflow`], optionally downloading the
    /// [`ExtractionResult`] from S3/MinIO once completed.
    pub async fn get_job_status(
        &self,
        workflow_id: &str,
        include_result: bool,
    ) -> TemporalResult<TemporalJobStatus> {
        let handle = self
            .client
            .get_workflow_handle::<DocumentExtractionWorkflow>(workflow_id.to_string());

        let desc = handle
            .describe(WorkflowDescribeOptions::default())
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("describe '{workflow_id}' failed: {e}")))?;

        let progress: Option<WorkflowProgressState> = handle
            .query(
                DocumentExtractionWorkflow::get_progress,
                (),
                WorkflowQueryOptions::default(),
            )
            .await
            .ok();

        let status = desc.status();
        let state = match status {
            WorkflowExecutionStatus::Running => {
                if progress.as_ref().is_some_and(|p| p.stage == WorkflowStage::Queued) {
                    "pending"
                } else {
                    "running"
                }
            }
            WorkflowExecutionStatus::Completed => "completed",
            WorkflowExecutionStatus::Failed | WorkflowExecutionStatus::TimedOut => "failed",
            WorkflowExecutionStatus::Canceled | WorkflowExecutionStatus::Terminated => "cancelled",
            _ => "running",
        }
        .to_string();

        let mut result_s3_uri = progress.as_ref().and_then(|p| p.result_s3_uri.clone());
        let mut error = progress.as_ref().and_then(|p| p.message.clone());
        let mut result = None;

        if status == WorkflowExecutionStatus::Completed {
            if result_s3_uri.is_none()
                && let Ok(out) = handle.get_result(WorkflowGetResultOptions::default()).await
            {
                result_s3_uri = Some(out.result_s3_uri);
            }
            if include_result
                && let Some(ref uri) = result_s3_uri
            {
                result = Some(self.load_result_from_s3(uri).await?);
            }
        } else if matches!(status, WorkflowExecutionStatus::Failed | WorkflowExecutionStatus::TimedOut)
            && error.is_none()
            && let Err(e) = handle.get_result(WorkflowGetResultOptions::default()).await
        {
            error = Some(e.to_string());
        }

        Ok(TemporalJobStatus {
            job_id: workflow_id.to_string(),
            state,
            stage: progress.as_ref().map(|p| p.stage),
            mime_type: progress.as_ref().and_then(|p| p.mime_type.clone()),
            content_hash: progress.as_ref().and_then(|p| p.content_hash.clone()),
            cache_hit: progress.as_ref().is_some_and(|p| p.cache_hit),
            result_s3_uri,
            result,
            error,
        })
    }

    /// Request cooperative cancellation of a running workflow.
    pub async fn cancel_job(&self, workflow_id: &str) -> TemporalResult<()> {
        let handle = self
            .client
            .get_workflow_handle::<DocumentExtractionWorkflow>(workflow_id.to_string());
        handle
            .cancel(WorkflowCancelOptions::default())
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("cancel '{workflow_id}' failed: {e}")))
    }

    /// Load and deserialize an [`ExtractionResult`] persisted in S3/MinIO.
    pub async fn load_result_from_s3(&self, result_s3_uri: &str) -> TemporalResult<ExtractionResult> {
        let key = self.store.resolve_key(result_s3_uri)?;
        let bytes = self.store.get_bytes(&key).await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| TemporalPipelineError::Codec(format!("result JSON decode failed: {e}")))
    }
}

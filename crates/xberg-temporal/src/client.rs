//! High-level Temporal client for submitting, awaiting, querying, and cancelling
//! Xberg extraction workflows (used by REST API, CLI, and MCP server).

use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use temporalio_client::errors::WorkflowInteractionError;
use temporalio_client::{
    Client, ClientOptions, Connection, ConnectionOptions, TlsOptions, Url, WorkflowCancelOptions,
    WorkflowDescribeOptions, WorkflowExecutionStatus, WorkflowGetResultOptions, WorkflowQueryOptions,
    WorkflowStartOptions,
};
use temporalio_common::MemoValues;
use uuid::Uuid;
use xberg::core::config::{ExtractionConfig, ExtractionResult};
use xberg::engine::seams::AsyncExtractionOptions;

use crate::config::{RuntimeConfig, TaskQueueConfig, TemporalConfig};
use crate::error::{TemporalPipelineError, TemporalResult};
use crate::storage::{BlobStore, ObjectStoreBlobStore};
use crate::types::{
    BatchDocumentItem, BatchExtractionWorkflowInput, BatchExtractionWorkflowOutput, ChunkTextWorkflowInput,
    ChunkTextWorkflowOutput, EmbedTextWorkflowInput, EmbedTextWorkflowOutput, ExtractionWorkflowInput,
    ExtractionWorkflowOutput, UrlIngestionWorkflowInput, UrlIngestionWorkflowOutput, WorkflowProgressState,
    WorkflowStage,
};
use crate::workflows::{
    BatchExtractionWorkflow, ChunkTextWorkflow, DocumentExtractionWorkflow, EmbedTextWorkflow, UrlIngestionWorkflow,
};

const IMAGE_DATA_MEMO: &str = "xberg_include_image_data";

fn rfc3339(time: SystemTime) -> String {
    jiff::Timestamp::try_from(time)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

/// Normalized status of a Temporal extraction workflow job (for REST `GET /jobs/{id}`,
/// CLI polling, and MCP status tools).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemporalJobStatus {
    /// Temporal workflow ID.
    pub job_id: String,
    /// High-level execution state (`pending`, `running`, `completed`, `failed`, `cancelled`).
    pub state: String,
    /// Creation and last known state-change times from Temporal.
    pub created_at: String,
    pub updated_at: String,
    /// Requested image byte delivery policy.
    pub include_image_data: bool,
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
    connect_temporal_client_with_options(cfg, ClientOptions::new(&cfg.namespace).build()).await
}

pub(crate) async fn connect_temporal_client_with_store(
    cfg: &TemporalConfig,
    store: Arc<dyn BlobStore>,
) -> TemporalResult<Client> {
    let options = ClientOptions::new(&cfg.namespace)
        .data_converter(crate::payload_codec::data_converter(store))
        .build();
    connect_temporal_client_with_options(cfg, options).await
}

async fn connect_temporal_client_with_options(cfg: &TemporalConfig, options: ClientOptions) -> TemporalResult<Client> {
    let url = Url::from_str(&cfg.address)
        .map_err(|e| TemporalPipelineError::Config(format!("invalid TEMPORAL_ADDRESS '{}': {e}", cfg.address)))?;

    let conn_opts = ConnectionOptions::new(url)
        .maybe_tls_options(cfg.tls_enabled.then(TlsOptions::default))
        .maybe_api_key(cfg.api_key.clone())
        .build();

    let connection = Connection::connect(conn_opts)
        .await
        .map_err(|e| TemporalPipelineError::Temporal(format!("failed to connect to Temporal: {e}")))?;

    let client = Client::new(connection, options)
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
        let client = connect_temporal_client_with_store(&cfg.temporal, Arc::clone(&store)).await?;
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

    /// Construct from already-initialized components and install the Xberg payload converter.
    pub fn from_parts(mut client: Client, store: Arc<dyn BlobStore>, queues: TaskQueueConfig) -> Self {
        client.options_mut().data_converter = crate::payload_codec::data_converter(Arc::clone(&store));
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

    pub(crate) fn workflow_start_options(&self, id: &str, options: AsyncExtractionOptions) -> WorkflowStartOptions {
        let mut memo = MemoValues::new();
        memo.insert(IMAGE_DATA_MEMO, options.include_image_data);
        WorkflowStartOptions::new(self.queues.cpu.clone(), id.to_owned())
            .maybe_execution_timeout(options.timeout_secs.map(|secs| Duration::from_secs(secs.max(1))))
            .memo(memo)
            .build()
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
        let options = AsyncExtractionOptions {
            timeout_secs: config.extraction_timeout_secs,
            include_image_data: true,
        };
        self.start_document(
            ExtractionWorkflowInput {
                input_s3_uri,
                filename,
                declared_mime,
                config,
                layout_pages,
                archive_plan_s3_key: None,
                queues: self.queues.clone(),
            },
            options,
        )
        .await
    }

    pub(crate) async fn start_document(
        &self,
        mut input: ExtractionWorkflowInput,
        options: AsyncExtractionOptions,
    ) -> TemporalResult<String> {
        // Validate S3 URI / bucket eagerly before scheduling a workflow.
        let key = self.store.resolve_key(&input.input_s3_uri)?;
        if input.filename.is_none()
            && let Some(name) = key.rsplit('/').next()
            && name.contains('.')
        {
            input.filename = Some(name.to_owned());
        }
        let workflow_id = format!("xberg-extract-{}", Uuid::new_v4());
        let opts = self.workflow_start_options(&workflow_id, options);
        self.client
            .start_workflow(DocumentExtractionWorkflow::run, input, opts)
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
        let cancellation = config.cancel_token.clone();
        let wf_id = self
            .stage_and_start_extraction(bytes, filename, declared_mime, config, layout_pages)
            .await?;
        let result = self
            .await_with_cancellation(&wf_id, cancellation.as_ref(), self.await_extraction_result(&wf_id))
            .await?;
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
        let cancellation = config.cancel_token.clone();
        let wf_id = self
            .start_extraction_from_s3(input_s3_uri, filename, declared_mime, config, layout_pages)
            .await?;
        let result = self
            .await_with_cancellation(&wf_id, cancellation.as_ref(), self.await_extraction_result(&wf_id))
            .await?;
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
        self.start_batch_with_options(items, config, max_concurrency, AsyncExtractionOptions::default())
            .await
    }

    pub(crate) async fn start_batch_with_options(
        &self,
        items: Vec<BatchDocumentItem>,
        config: ExtractionConfig,
        max_concurrency: usize,
        options: AsyncExtractionOptions,
    ) -> TemporalResult<String> {
        for item in &items {
            if item.preparation_error.is_none() && !crate::types::is_http_url(&item.input_s3_uri) {
                self.store.resolve_key(&item.input_s3_uri)?;
            }
        }

        let workflow_id = format!("xberg-batch-{}", Uuid::new_v4());
        let wf_input = BatchExtractionWorkflowInput {
            items,
            config,
            max_concurrency: max_concurrency.max(1),
            queues: self.queues.clone(),
        };

        let opts = self.workflow_start_options(&workflow_id, options);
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

    pub(crate) async fn load_batch_result(
        &self,
        output: BatchExtractionWorkflowOutput,
    ) -> TemporalResult<ExtractionResult> {
        if let Some(uri) = output.result_s3_uri {
            self.load_result_from_s3(&uri).await
        } else {
            crate::activities::assemble_batch_results(&self.store, output.items).await
        }
    }

    /// Start a [`UrlIngestionWorkflow`] for an `http://` or `https://` URL.
    pub async fn start_url_extraction(
        &self,
        url: String,
        config: ExtractionConfig,
        max_concurrency: usize,
    ) -> TemporalResult<String> {
        let options = AsyncExtractionOptions {
            timeout_secs: config.extraction_timeout_secs,
            include_image_data: true,
        };
        self.start_url_with_options(url, config, max_concurrency, options).await
    }

    pub(crate) async fn start_url_with_options(
        &self,
        url: String,
        config: ExtractionConfig,
        max_concurrency: usize,
        options: AsyncExtractionOptions,
    ) -> TemporalResult<String> {
        if !crate::types::is_http_url(&url) {
            return Err(TemporalPipelineError::InvalidInput(format!(
                "expected http:// or https:// URL, got '{url}'"
            )));
        }
        let workflow_id = format!("xberg-url-{}", Uuid::new_v4());
        let wf_input = UrlIngestionWorkflowInput {
            url,
            config,
            max_concurrency: max_concurrency.max(1),
            queues: self.queues.clone(),
        };
        let opts = self.workflow_start_options(&workflow_id, options);
        self.client
            .start_workflow(UrlIngestionWorkflow::run, wf_input, opts)
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("failed to start URL workflow: {e}")))?;
        Ok(workflow_id)
    }

    /// Start a [`UrlIngestionWorkflow`], await completion, and load the combined [`ExtractionResult`].
    pub async fn extract_url(
        &self,
        url: String,
        config: ExtractionConfig,
    ) -> TemporalResult<(String, ExtractionResult)> {
        let cancellation = config.cancel_token.clone();
        let concurrency = config.max_concurrent_extractions.unwrap_or(16);
        let wf_id = self.start_url_extraction(url, config, concurrency).await?;
        let handle = self.client.get_workflow_handle::<UrlIngestionWorkflow>(wf_id.clone());
        let out: UrlIngestionWorkflowOutput = self
            .await_with_cancellation(&wf_id, cancellation.as_ref(), async {
                handle
                    .get_result(WorkflowGetResultOptions::default())
                    .await
                    .map_err(|e| TemporalPipelineError::Temporal(format!("URL workflow '{wf_id}' failed: {e}")))
            })
            .await?;
        let res = self.load_result_from_s3(&out.result_s3_uri).await?;
        Ok((wf_id, res))
    }

    /// Execute standalone text chunking via [`ChunkTextWorkflow`] and S3/MinIO.
    pub async fn chunk_text(
        &self,
        text: String,
        chunking_config_json: serde_json::Value,
    ) -> TemporalResult<Vec<String>> {
        let (obj_ref, _) = self.store.stage_input_bytes(Bytes::from(text.into_bytes())).await?;
        let wf_id = format!("xberg-chunk-{}", Uuid::new_v4());
        let opts = WorkflowStartOptions::new(self.queues.cpu.clone(), wf_id.clone()).build();
        let handle = self
            .client
            .start_workflow(
                ChunkTextWorkflow::run,
                ChunkTextWorkflowInput {
                    text_s3_uri: obj_ref.to_s3_uri(),
                    chunking_config_json,
                    queues: self.queues.clone(),
                },
                opts,
            )
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("failed to start chunk workflow: {e}")))?;
        let out: ChunkTextWorkflowOutput = handle
            .get_result(WorkflowGetResultOptions::default())
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("chunk workflow '{wf_id}' failed: {e}")))?;
        let key = self.store.resolve_key(&out.chunks_s3_uri)?;
        let raw = self.store.get_bytes(&key).await?;
        serde_json::from_slice(&raw)
            .map_err(|e| TemporalPipelineError::Codec(format!("chunk output decode failed: {e}")))
    }

    /// Execute standalone text embedding via [`EmbedTextWorkflow`] on `xberg-embed` and S3/MinIO.
    pub async fn embed_texts(
        &self,
        texts: Vec<String>,
        embedding_config_json: serde_json::Value,
    ) -> TemporalResult<Vec<Vec<f32>>> {
        let payload = serde_json::to_vec(&texts)
            .map_err(|e| TemporalPipelineError::Codec(format!("embed input JSON encode failed: {e}")))?;
        let (obj_ref, _) = self.store.stage_input_bytes(Bytes::from(payload)).await?;
        let wf_id = format!("xberg-embed-{}", Uuid::new_v4());
        let opts = WorkflowStartOptions::new(self.queues.cpu.clone(), wf_id.clone()).build();
        let handle = self
            .client
            .start_workflow(
                EmbedTextWorkflow::run,
                EmbedTextWorkflowInput {
                    texts_s3_uri: obj_ref.to_s3_uri(),
                    embedding_config_json,
                    queues: self.queues.clone(),
                },
                opts,
            )
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("failed to start embed workflow: {e}")))?;
        let out: EmbedTextWorkflowOutput = handle
            .get_result(WorkflowGetResultOptions::default())
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("embed workflow '{wf_id}' failed: {e}")))?;
        let key = self.store.resolve_key(&out.embeddings_s3_uri)?;
        let raw = self.store.get_bytes(&key).await?;
        serde_json::from_slice(&raw)
            .map_err(|e| TemporalPipelineError::Codec(format!("embed output decode failed: {e}")))
    }

    /// Return `(cached_objects, total_size_mb)` for the S3/MinIO result cache (`cache/v1/`).
    pub async fn cache_stats(&self) -> TemporalResult<(usize, f64)> {
        let entries = self.store.list_prefix("cache/v1").await?;
        let count = entries.len();
        let total_bytes: u64 = entries.iter().map(|(_, size)| *size).sum();
        Ok((count, total_bytes as f64 / (1024.0 * 1024.0)))
    }

    /// Delete all entries in the S3/MinIO result cache (`cache/v1/`), returning `(removed, freed_mb)`.
    pub async fn clear_cache(&self) -> TemporalResult<(usize, f64)> {
        let (removed, freed_bytes) = self.store.delete_prefix("cache/v1").await?;
        Ok((removed, freed_bytes as f64 / (1024.0 * 1024.0)))
    }

    /// Describe an Xberg extraction job and optionally retrieve its typed result.
    pub async fn get_job_status(&self, workflow_id: &str, include_result: bool) -> TemporalResult<TemporalJobStatus> {
        let handle = self
            .client
            .get_workflow_handle::<DocumentExtractionWorkflow>(workflow_id.to_owned());
        let desc = handle
            .describe(WorkflowDescribeOptions::default())
            .await
            .map_err(|error| match error {
                WorkflowInteractionError::NotFound(_) => TemporalPipelineError::JobNotFound(workflow_id.to_owned()),
                error => TemporalPipelineError::Temporal(format!("describe '{workflow_id}' failed: {error}")),
            })?;
        let workflow_type = desc.workflow_type();
        if !matches!(
            workflow_type,
            "xberg.DocumentExtractionWorkflow" | "xberg.BatchExtractionWorkflow" | "xberg.UrlIngestionWorkflow"
        ) {
            return Err(TemporalPipelineError::JobNotFound(workflow_id.to_owned()));
        }

        let execution_status = desc.status();
        let created = desc.start_time().unwrap_or_else(SystemTime::now);
        let mut status = TemporalJobStatus {
            job_id: workflow_id.to_owned(),
            state: match execution_status {
                WorkflowExecutionStatus::Completed => "completed",
                WorkflowExecutionStatus::Failed | WorkflowExecutionStatus::TimedOut => "failed",
                WorkflowExecutionStatus::Canceled | WorkflowExecutionStatus::Terminated => "cancelled",
                _ => "running",
            }
            .to_owned(),
            created_at: rfc3339(created),
            updated_at: rfc3339(desc.close_time().unwrap_or(created)),
            include_image_data: desc.memo().get::<bool>(IMAGE_DATA_MEMO).ok().flatten().unwrap_or(false),
            stage: None,
            mime_type: None,
            content_hash: None,
            cache_hit: false,
            result_s3_uri: None,
            result: None,
            error: None,
        };
        match execution_status {
            WorkflowExecutionStatus::Completed => {
                status.stage = Some(WorkflowStage::Completed);
                match workflow_type {
                    "xberg.BatchExtractionWorkflow" => {
                        let output = self.await_batch_output(workflow_id).await?;
                        status.result_s3_uri.clone_from(&output.result_s3_uri);
                        if include_result {
                            status.result = Some(self.load_batch_result(output).await?);
                        }
                    }
                    "xberg.UrlIngestionWorkflow" => {
                        let handle = self
                            .client
                            .get_workflow_handle::<UrlIngestionWorkflow>(workflow_id.to_owned());
                        let output = handle
                            .get_result(WorkflowGetResultOptions::default())
                            .await
                            .map_err(|err| {
                                TemporalPipelineError::Temporal(format!("read URL result '{workflow_id}': {err}"))
                            })?;
                        status.result_s3_uri = Some(output.result_s3_uri);
                    }
                    _ => {
                        let output = handle
                            .get_result(WorkflowGetResultOptions::default())
                            .await
                            .map_err(|err| {
                                TemporalPipelineError::Temporal(format!("read document result '{workflow_id}': {err}"))
                            })?;
                        status.mime_type = Some(output.mime_type);
                        status.content_hash = Some(output.content_hash);
                        status.cache_hit = output.cache_hit;
                        status.result_s3_uri = Some(output.result_s3_uri);
                    }
                }
                if include_result
                    && status.result.is_none()
                    && let Some(uri) = status.result_s3_uri.as_deref()
                {
                    status.result = Some(self.load_result_from_s3(uri).await?);
                }
            }
            WorkflowExecutionStatus::Failed | WorkflowExecutionStatus::TimedOut => {
                status.stage = Some(WorkflowStage::Failed);
                status.error = handle
                    .get_result(WorkflowGetResultOptions::default())
                    .await
                    .err()
                    .map(|err| err.to_string());
            }
            WorkflowExecutionStatus::Canceled | WorkflowExecutionStatus::Terminated => {
                status.stage = Some(WorkflowStage::Cancelled);
            }
            WorkflowExecutionStatus::Running => {
                let query = async {
                    match workflow_type {
                        "xberg.BatchExtractionWorkflow" => {
                            let handle = self
                                .client
                                .get_workflow_handle::<BatchExtractionWorkflow>(workflow_id.to_owned());
                            let batch = handle
                                .query(
                                    BatchExtractionWorkflow::get_progress,
                                    (),
                                    WorkflowQueryOptions::default(),
                                )
                                .await
                                .ok()?;
                            Some(WorkflowProgressState {
                                stage: if batch.completed == batch.total {
                                    WorkflowStage::MergingResults
                                } else {
                                    WorkflowStage::Extracting
                                },
                                ..Default::default()
                            })
                        }
                        "xberg.UrlIngestionWorkflow" => {
                            let handle = self
                                .client
                                .get_workflow_handle::<UrlIngestionWorkflow>(workflow_id.to_owned());
                            handle
                                .query(UrlIngestionWorkflow::get_progress, (), WorkflowQueryOptions::default())
                                .await
                                .ok()
                        }
                        _ => handle
                            .query(
                                DocumentExtractionWorkflow::get_progress,
                                (),
                                WorkflowQueryOptions::default(),
                            )
                            .await
                            .ok(),
                    }
                };
                if let Ok(Some(progress)) = tokio::time::timeout(Duration::from_secs(2), query).await {
                    status.stage = Some(progress.stage);
                    if progress.stage == WorkflowStage::Queued {
                        status.state = "pending".to_owned();
                    }
                    status.mime_type = progress.mime_type;
                    status.content_hash = progress.content_hash;
                    status.cache_hit = progress.cache_hit;
                }
            }
            _ => {}
        }
        Ok(status)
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

    pub(crate) async fn await_with_cancellation<T>(
        &self,
        workflow_id: &str,
        token: Option<&xberg::cancellation::CancellationToken>,
        wait: impl std::future::Future<Output = TemporalResult<T>>,
    ) -> TemporalResult<T> {
        let Some(token) = token else { return wait.await };
        tokio::select! {
            result = wait => result,
            () = async {
                while !token.is_cancelled() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            } => {
                self.cancel_job(workflow_id).await?;
                Err(xberg::XbergError::Cancelled.into())
            }
        }
    }

    /// Load and deserialize an [`ExtractionResult`] persisted in S3/MinIO.
    pub async fn load_result_from_s3(&self, result_s3_uri: &str) -> TemporalResult<ExtractionResult> {
        let key = self.store.resolve_key(result_s3_uri)?;
        let bytes = self.store.get_bytes(&key).await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| TemporalPipelineError::Codec(format!("result JSON decode failed: {e}")))
    }
}

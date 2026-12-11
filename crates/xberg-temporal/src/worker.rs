//! Scalable multi-queue Temporal Worker host for Xberg.
//!
//! A single `xberg worker` process can listen on all task queues (`--queues all`,
//! ideal for single-node or dev deployments) or specialize on a subset such as
//! `--queues cpu`, `--queues ocr` (GPU nodes), `--queues llm`, or `--queues embed`.

use std::sync::Arc;

use futures::future::try_join_all;
use temporalio_sdk::{Runtime, Worker, WorkerOptions};

use crate::activities::XbergActivities;
use crate::client::connect_temporal_client_with_store;
use crate::config::RuntimeConfig;
use crate::error::{TemporalPipelineError, TemporalResult};
use crate::storage::{BlobStore, ObjectStoreBlobStore};
use crate::workflows::{
    BatchExtractionWorkflow, ChunkTextWorkflow, DocumentExtractionWorkflow, EmbedTextWorkflow,
    SpecializedExtractionWorkflow, UrlIngestionWorkflow,
};

/// Options controlling worker queue subscriptions and concurrency.
#[derive(Debug, Clone)]
pub struct WorkerRunOptions {
    /// Queue selector (`"all"` or comma-separated aliases/names such as `"cpu,ocr"`).
    pub queue_selector: String,
}

impl Default for WorkerRunOptions {
    fn default() -> Self {
        Self {
            queue_selector: std::env::var("XBERG_TEMPORAL_QUEUES").unwrap_or_else(|_| "all".to_string()),
        }
    }
}

/// Start and run Temporal worker(s) until Ctrl-C / SIGTERM or a fatal error.
pub async fn run_worker(cfg: &RuntimeConfig, opts: WorkerRunOptions) -> TemporalResult<()> {
    if let Err(err) = crate::deepseek_ocr::register_deepseek_api_ocr_backend() {
        tracing::warn!(error = %err, "Failed to register built-in deepseek-api OCR backend");
    }
    if let Err(err) = crate::aws_textract::register_aws_textract_ocr_backend() {
        tracing::warn!(error = %err, "Failed to register built-in aws-textract OCR backend");
    }
    if let Err(err) = crate::gcp_documentai::register_gcp_documentai_ocr_backend() {
        tracing::warn!(error = %err, "Failed to register built-in gcp-documentai OCR backend");
    }

    let store: Arc<dyn BlobStore> = Arc::new(ObjectStoreBlobStore::from_s3_config(&cfg.storage)?);
    let client = connect_temporal_client_with_store(&cfg.temporal, Arc::clone(&store)).await?;
    let runtime = Runtime::from_current_tokio(Default::default())
        .map_err(|e| TemporalPipelineError::Temporal(format!("failed to init Temporal runtime: {e}")))?;

    let queues = cfg.temporal.queues.resolve_worker_queues(&opts.queue_selector);
    let cpu_queue = cfg.temporal.queues.cpu.clone();

    tracing::info!(
        temporal_address = %cfg.temporal.address,
        namespace = %cfg.temporal.namespace,
        bucket = %cfg.storage.bucket,
        queues = ?queues,
        "Starting Xberg Temporal worker"
    );

    let mut workers = Vec::with_capacity(queues.len());
    let mut shutdown_handles = Vec::with_capacity(queues.len());

    for queue in queues {
        let is_workflow_queue = queue == cpu_queue;
        let activities = XbergActivities::new(Arc::clone(&store));

        let mut builder = WorkerOptions::new(queue.clone()).register_activities(activities);
        if is_workflow_queue {
            builder = builder
                .register_workflow::<DocumentExtractionWorkflow>()
                .map_err(|e| TemporalPipelineError::Temporal(format!("register DocumentExtractionWorkflow: {e}")))?
                .register_workflow::<SpecializedExtractionWorkflow>()
                .map_err(|e| TemporalPipelineError::Temporal(format!("register SpecializedExtractionWorkflow: {e}")))?
                .register_workflow::<BatchExtractionWorkflow>()
                .map_err(|e| TemporalPipelineError::Temporal(format!("register BatchExtractionWorkflow: {e}")))?
                .register_workflow::<UrlIngestionWorkflow>()
                .map_err(|e| TemporalPipelineError::Temporal(format!("register UrlIngestionWorkflow: {e}")))?
                .register_workflow::<ChunkTextWorkflow>()
                .map_err(|e| TemporalPipelineError::Temporal(format!("register ChunkTextWorkflow: {e}")))?
                .register_workflow::<EmbedTextWorkflow>()
                .map_err(|e| TemporalPipelineError::Temporal(format!("register EmbedTextWorkflow: {e}")))?;
        }
        let worker_opts = builder.build();

        let worker = Worker::new(&runtime, client.clone(), worker_opts).map_err(|e| {
            TemporalPipelineError::Temporal(format!("failed to create worker for queue '{queue}': {e}"))
        })?;

        shutdown_handles.push((queue.clone(), worker.shutdown_handle()));
        workers.push((queue, is_workflow_queue, worker));
    }

    // Single signal handler gracefully drains every queue worker on Ctrl-C.
    let signal_task = tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        for (queue, shutdown) in shutdown_handles {
            tracing::info!(queue = %queue, "Received shutdown signal; draining Temporal worker");
            shutdown();
        }
    });

    // `Worker::run` is `!Send` (workflows execute on a local task set); `try_join_all`
    // polls all queue workers concurrently while activities still execute across Tokio threads.
    let res = try_join_all(
        workers
            .into_iter()
            .map(|(queue, is_workflow_queue, mut worker)| async move {
                tracing::info!(queue = %queue, workflow_host = is_workflow_queue, "Temporal worker polling");
                worker
                    .run()
                    .await
                    .map_err(|e| TemporalPipelineError::Temporal(format!("worker '{queue}' exited with error: {e}")))
            }),
    )
    .await;

    signal_task.abort();
    res.map(|_| ())
}

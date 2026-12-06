//! Temporal worker, job management, and Temporal executor bootstrap commands.

use std::io::Read;
use std::sync::Arc;

use anyhow::{Context, Result};
use bytes::Bytes;
use xberg::ExtractionConfig;
use xberg_temporal::{RuntimeConfig, WorkerRunOptions, XbergTemporalClient, run_worker};

use crate::WireFormat;
use crate::commands::extract::ExtractInputSource;

/// Connect to Temporal + S3/MinIO from environment variables (or `.env`) and install
/// the [`XbergTemporalClient`] as the process-wide [`xberg::engine::seams::PipelineExecutor`].
pub async fn init_temporal_executor_async() -> Result<Arc<XbergTemporalClient>> {
    let cfg = RuntimeConfig::from_env().context(
        "Temporal + S3/MinIO configuration is required. Set TEMPORAL_ADDRESS and S3_BUCKET (or create a .env file; see .env.example).",
    )?;
    let client = Arc::new(
        XbergTemporalClient::connect(&cfg)
            .await
            .context("Failed to connect to Temporal / S3 object storage")?,
    );
    xberg::engine::seams::set_global_pipeline_executor(client.clone());
    Ok(client)
}

/// Synchronous wrapper around [`init_temporal_executor_async`] using Xberg's shared runtime.
pub fn init_temporal_executor(config: &ExtractionConfig) -> Result<Arc<XbergTemporalClient>> {
    xberg::core::runtime::block_on_shared_runtime(init_temporal_executor_async(), config.concurrency.as_ref())
        .map_err(|e| anyhow::anyhow!("Failed to initialize shared runtime: {e}"))?
}

/// Run the Temporal worker (`xberg worker --queues all|cpu,ocr,llm,embed`).
pub fn worker_command(queues: String) -> Result<()> {
    let cfg = RuntimeConfig::from_env().context(
        "Temporal + S3/MinIO configuration is required to run a worker. Set TEMPORAL_ADDRESS and S3_BUCKET (see .env.example).",
    )?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .context("Failed to create Tokio worker runtime")?;

    rt.block_on(run_worker(&cfg, WorkerRunOptions { queue_selector: queues }))
        .map_err(|e| anyhow::anyhow!("Temporal worker exited with error: {e}"))
}

/// Submit a single extraction asynchronously to Temporal and print the workflow/job ID.
#[expect(
    clippy::print_stdout,
    reason = "workflow ID / JSON envelope is the command's primary stdout output"
)]
pub fn extract_async_command(
    input: ExtractInputSource,
    config: ExtractionConfig,
    mime_type: Option<String>,
    format: WireFormat,
) -> Result<()> {
    let client = init_temporal_executor(&config)?;
    let workflow_id = xberg::core::runtime::block_on_shared_runtime(
        async move {
            match input {
                ExtractInputSource::Stdin => {
                    let mut buf = Vec::new();
                    std::io::stdin()
                        .read_to_end(&mut buf)
                        .context("Failed to read document bytes from stdin")?;
                    client
                        .stage_and_start_extraction(Bytes::from(buf), None, mime_type, config, None)
                        .await
                        .map_err(|e| anyhow::anyhow!("{e}"))
                }
                ExtractInputSource::Uri(uri) => {
                    if uri.starts_with("s3://") {
                        let filename = uri.rsplit('/').next().map(ToString::to_string);
                        client
                            .start_extraction_from_s3(uri, filename, mime_type, config, None)
                            .await
                            .map_err(|e| anyhow::anyhow!("{e}"))
                    } else {
                        let local = crate::commands::extract::uri_to_local_path(&uri)?;
                        let raw = tokio::fs::read(&local)
                            .await
                            .with_context(|| format!("Failed to read '{}'", local.display()))?;
                        let filename = local.file_name().and_then(|n| n.to_str()).map(ToString::to_string);
                        client
                            .stage_and_start_extraction(Bytes::from(raw), filename, mime_type, config, None)
                            .await
                            .map_err(|e| anyhow::anyhow!("{e}"))
                    }
                }
            }
        },
        None,
    )
    .map_err(|e| anyhow::anyhow!("{e}"))??;

    match format {
        WireFormat::Text => println!("{workflow_id}"),
        WireFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({ "job_id": workflow_id }))?
            );
        }
        WireFormat::Toon => {
            println!("{}", serde_toon::to_string(&serde_json::json!({ "job_id": workflow_id }))?);
        }
    }
    Ok(())
}

/// Query status (and optionally download the completed result) for a Temporal workflow job.
#[expect(
    clippy::print_stdout,
    reason = "job status output is written to stdout"
)]
pub fn job_status_command(job_id: String, include_result: bool, format: WireFormat) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let status = rt.block_on(async {
        let client = init_temporal_executor_async().await?;
        client
            .get_job_status(&job_id, include_result)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))
    })?;

    match format {
        WireFormat::Text => {
            println!("Job ID: {}", status.job_id);
            println!("State:  {}", status.state);
            if let Some(stage) = status.stage {
                println!("Stage:  {stage:?}");
            }
            if let Some(ref mime) = status.mime_type {
                println!("MIME:   {mime}");
            }
            if let Some(ref uri) = status.result_s3_uri {
                println!("Result: {uri}");
            }
            if let Some(ref err) = status.error {
                println!("Error:  {err}");
            }
            if include_result
                && let Some(ref res) = status.result
                && let Some(doc) = res.results.first()
            {
                println!("\n{}", doc.content);
            }
        }
        WireFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&status)?);
        }
        WireFormat::Toon => {
            println!("{}", serde_toon::to_string(&status)?);
        }
    }
    Ok(())
}

/// Request cooperative cancellation of a Temporal workflow job.
#[expect(
    clippy::print_stdout,
    reason = "cancellation acknowledgement is written to stdout"
)]
pub fn job_cancel_command(job_id: String) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async {
        let client = init_temporal_executor_async().await?;
        client
            .cancel_job(&job_id)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))
    })?;
    println!("Cancellation requested for job '{job_id}'");
    Ok(())
}

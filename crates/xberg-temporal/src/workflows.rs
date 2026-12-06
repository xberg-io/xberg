//! Deterministic Temporal Workflows orchestrating Xberg document extraction.
//!
//! - [`DocumentExtractionWorkflow`]: Orchestrates a single document across the
//!   `xberg-cpu`, `xberg-ocr`, `xberg-llm`, and `xberg-embed` task queues with
//!   per-stage retry policies, heartbeat timeouts, and live `get_progress` queries.
//! - [`BatchExtractionWorkflow`]: Fans out child [`DocumentExtractionWorkflow`]s
//!   with bounded concurrency and deterministic `join_all` fan-in.

use std::time::Duration;

use temporalio_common::RetryPolicy;
use temporalio_macros::{workflow, workflow_methods};
use temporalio_sdk::workflows::join_all;
use temporalio_sdk::{
    ActivityCancellationType, ActivityOptions, ChildWorkflowOptions, ParentClosePolicy, WorkflowContext,
    WorkflowContextView, WorkflowResult,
};

use crate::activities::XbergActivities;
use crate::types::{
    BatchExtractionWorkflowInput, BatchExtractionWorkflowOutput, BatchItemOutcome, BatchProgressState,
    EmbeddedImageOcrActivityInput, ExtractFormatActivityInput, ExtractionWorkflowInput, ExtractionWorkflowOutput,
    FinalizeActivityInput, IngestPlanActivityInput, PostProcessActivityInput, StructuredLlmActivityInput,
    WorkflowProgressState, WorkflowStage,
};

fn cpu_retry_policy() -> RetryPolicy {
    RetryPolicy::builder()
        .initial_interval(Duration::from_secs(1))
        .backoff_coefficient(2.0)
        .maximum_interval(Duration::from_secs(30))
        .maximum_attempts(3)
        .build()
}

fn ocr_retry_policy() -> RetryPolicy {
    RetryPolicy::builder()
        .initial_interval(Duration::from_secs(2))
        .backoff_coefficient(2.0)
        .maximum_interval(Duration::from_secs(60))
        .maximum_attempts(3)
        .build()
}

fn llm_retry_policy() -> RetryPolicy {
    // External LLM APIs frequently return 429 / 503; give them generous exponential backoff.
    RetryPolicy::builder()
        .initial_interval(Duration::from_secs(2))
        .backoff_coefficient(2.0)
        .maximum_interval(Duration::from_secs(120))
        .maximum_attempts(6)
        .build()
}

fn embed_retry_policy() -> RetryPolicy {
    RetryPolicy::builder()
        .initial_interval(Duration::from_secs(2))
        .backoff_coefficient(2.0)
        .maximum_interval(Duration::from_secs(60))
        .maximum_attempts(4)
        .build()
}

/// Core Temporal workflow replacing Xberg's local document extraction pipeline.
#[workflow]
pub struct DocumentExtractionWorkflow {
    input: ExtractionWorkflowInput,
    progress: WorkflowProgressState,
}

#[workflow_methods]
impl DocumentExtractionWorkflow {
    #[init]
    pub fn new(_ctx: &WorkflowContextView, input: ExtractionWorkflowInput) -> Self {
        Self {
            input,
            progress: WorkflowProgressState::default(),
        }
    }

    /// Live workflow progress query (replaces in-memory `GET /jobs/{id}` polling state).
    #[query(name = "get_progress")]
    pub fn get_progress(&self, _ctx: &WorkflowContextView) -> WorkflowProgressState {
        self.progress.clone()
    }

    #[run(name = "xberg.DocumentExtractionWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<ExtractionWorkflowOutput> {
        let workflow_id = ctx.workflow_id().to_string();
        let run_id = ctx.run_id().to_string();
        let input = ctx.state(|s| s.input.clone());

        // -------------------------------------------------------------------
        // Stage 1: Ingest, validate, sniff MIME, check S3 cache, and plan
        // -------------------------------------------------------------------
        ctx.state_mut(|s| s.progress.stage = WorkflowStage::Ingesting);

        let ingest_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(120))
            .task_queue(input.queues.cpu.clone())
            .heartbeat_timeout(Duration::from_secs(30))
            .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
            .retry_policy(cpu_retry_policy())
            .build();

        let ingest = ctx
            .execute_activity(
                XbergActivities::ingest_and_plan,
                IngestPlanActivityInput {
                    workflow_id: workflow_id.clone(),
                    input_s3_uri: input.input_s3_uri.clone(),
                    declared_mime: input.declared_mime.clone(),
                    config: input.config.clone(),
                },
                ingest_opts,
            )
            .await
            .map_err(|e| {
                ctx.state_mut(|s| {
                    s.progress.stage = WorkflowStage::Failed;
                    s.progress.message = Some(e.to_string());
                });
                e
            })?;

        ctx.state_mut(|s| {
            s.progress.mime_type = Some(ingest.plan.mime_type.clone());
            s.progress.content_hash = Some(ingest.plan.content_hash.clone());
        });

        // Cache hit short-circuit!
        if let Some(cached_uri) = ingest.cached_result_s3_uri {
            ctx.state_mut(|s| {
                s.progress.stage = WorkflowStage::Completed;
                s.progress.cache_hit = true;
                s.progress.result_s3_uri = Some(cached_uri.clone());
            });
            return Ok(ExtractionWorkflowOutput {
                workflow_id,
                result_s3_uri: cached_uri,
                cache_hit: true,
                mime_type: ingest.plan.mime_type,
                content_hash: ingest.plan.content_hash,
                warnings_count: ingest.cached_warnings_count,
            });
        }

        // -------------------------------------------------------------------
        // Stage 2: Extract format (routed to xberg-cpu or xberg-ocr)
        // -------------------------------------------------------------------
        ctx.state_mut(|s| s.progress.stage = WorkflowStage::Extracting);

        let extract_queue = if ingest.plan.route_extract_to_ocr_queue {
            input.queues.ocr.clone()
        } else {
            input.queues.cpu.clone()
        };
        let extract_timeout = if ingest.plan.route_extract_to_ocr_queue {
            Duration::from_secs(1800)
        } else {
            Duration::from_secs(300)
        };
        let extract_retry = if ingest.plan.route_extract_to_ocr_queue {
            ocr_retry_policy()
        } else {
            cpu_retry_policy()
        };

        let extract_opts = ActivityOptions::with_start_to_close_timeout(extract_timeout)
            .task_queue(extract_queue)
            .heartbeat_timeout(Duration::from_secs(45))
            .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
            .retry_policy(extract_retry)
            .build();

        let extracted = ctx
            .execute_activity(
                XbergActivities::extract_format,
                ExtractFormatActivityInput {
                    workflow_id: workflow_id.clone(),
                    run_id: run_id.clone(),
                    input_s3_uri: input.input_s3_uri.clone(),
                    mime_type: ingest.plan.mime_type.clone(),
                    config: input.config.clone(),
                    layout_pages: input.layout_pages.clone(),
                },
                extract_opts,
            )
            .await
            .map_err(|e| {
                ctx.state_mut(|s| {
                    s.progress.stage = WorkflowStage::Failed;
                    s.progress.message = Some(e.to_string());
                });
                e
            })?;

        // -------------------------------------------------------------------
        // Stage 3 (conditional): Embedded image OCR on xberg-ocr queue
        // -------------------------------------------------------------------
        let snapshot_key = if extracted.needs_embedded_image_ocr {
            ctx.state_mut(|s| s.progress.stage = WorkflowStage::ProcessingImages);

            let img_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(1800))
                .task_queue(input.queues.ocr.clone())
                .heartbeat_timeout(Duration::from_secs(45))
                .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
                .retry_policy(ocr_retry_policy())
                .build();

            let img_out = ctx
                .execute_activity(
                    XbergActivities::process_embedded_images,
                    EmbeddedImageOcrActivityInput {
                        workflow_id: workflow_id.clone(),
                        run_id: run_id.clone(),
                        snapshot_s3_key: extracted.snapshot_s3_key,
                        config: input.config.clone(),
                    },
                    img_opts,
                )
                .await
                .map_err(|e| {
                    ctx.state_mut(|s| {
                        s.progress.stage = WorkflowStage::Failed;
                        s.progress.message = Some(e.to_string());
                    });
                    e
                })?;
            img_out.snapshot_s3_key
        } else {
            extracted.snapshot_s3_key
        };

        // -------------------------------------------------------------------
        // Stage 4: Atomic Post-Process + Redaction + Validation + Render Prep
        // -------------------------------------------------------------------
        ctx.state_mut(|s| s.progress.stage = WorkflowStage::PostProcessing);

        let pp_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(600))
            .task_queue(input.queues.cpu.clone())
            .heartbeat_timeout(Duration::from_secs(45))
            .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
            .retry_policy(cpu_retry_policy())
            .build();

        let post = ctx
            .execute_activity(
                XbergActivities::postprocess_redact_render,
                PostProcessActivityInput {
                    workflow_id: workflow_id.clone(),
                    run_id: run_id.clone(),
                    snapshot_s3_key: snapshot_key,
                    config: input.config.clone(),
                },
                pp_opts,
            )
            .await
            .map_err(|e| {
                ctx.state_mut(|s| {
                    s.progress.stage = WorkflowStage::Failed;
                    s.progress.message = Some(e.to_string());
                });
                e
            })?;

        // -------------------------------------------------------------------
        // Stage 5 (conditional): Structured LLM extraction on xberg-llm queue
        // -------------------------------------------------------------------
        let llm_output_s3_key = if ingest.plan.needs_structured_llm {
            ctx.state_mut(|s| s.progress.stage = WorkflowStage::StructuredLlm);

            let llm_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(600))
                .task_queue(input.queues.llm.clone())
                .heartbeat_timeout(Duration::from_secs(60))
                .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
                .retry_policy(llm_retry_policy())
                .build();

            let llm_out = ctx
                .execute_activity(
                    XbergActivities::structured_llm_extract,
                    StructuredLlmActivityInput {
                        workflow_id: workflow_id.clone(),
                        run_id: run_id.clone(),
                        postprocess_s3_key: post.postprocess_s3_key.clone(),
                        config: input.config.clone(),
                    },
                    llm_opts,
                )
                .await
                .map_err(|e| {
                    ctx.state_mut(|s| {
                        s.progress.stage = WorkflowStage::Failed;
                        s.progress.message = Some(e.to_string());
                    });
                    e
                })?;
            Some(llm_out.llm_output_s3_key)
        } else {
            None
        };

        // -------------------------------------------------------------------
        // Stage 6: Finalize format, chunk, embed/rerank, persist & cache in S3
        // -------------------------------------------------------------------
        ctx.state_mut(|s| s.progress.stage = WorkflowStage::Finalizing);

        let finalize_queue = if ingest.plan.route_finalize_to_embed_queue {
            input.queues.embed.clone()
        } else {
            input.queues.cpu.clone()
        };
        let finalize_timeout = if ingest.plan.route_finalize_to_embed_queue {
            Duration::from_secs(1200)
        } else {
            Duration::from_secs(300)
        };

        let finalize_opts = ActivityOptions::with_start_to_close_timeout(finalize_timeout)
            .task_queue(finalize_queue)
            .heartbeat_timeout(Duration::from_secs(45))
            .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
            .retry_policy(embed_retry_policy())
            .build();

        let finalized = ctx
            .execute_activity(
                XbergActivities::chunk_embed_finalize,
                FinalizeActivityInput {
                    workflow_id: workflow_id.clone(),
                    postprocess_s3_key: post.postprocess_s3_key,
                    llm_output_s3_key,
                    cache_key: ingest.plan.cache_key,
                    cacheable: ingest.plan.cacheable,
                    config: input.config,
                },
                finalize_opts,
            )
            .await
            .map_err(|e| {
                ctx.state_mut(|s| {
                    s.progress.stage = WorkflowStage::Failed;
                    s.progress.message = Some(e.to_string());
                });
                e
            })?;

        ctx.state_mut(|s| {
            s.progress.stage = WorkflowStage::Completed;
            s.progress.result_s3_uri = Some(finalized.result_s3_uri.clone());
        });

        Ok(ExtractionWorkflowOutput {
            workflow_id,
            result_s3_uri: finalized.result_s3_uri,
            cache_hit: false,
            mime_type: ingest.plan.mime_type,
            content_hash: ingest.plan.content_hash,
            warnings_count: finalized.warnings_count,
        })
    }
}

/// Batch Temporal workflow fanning out child [`DocumentExtractionWorkflow`]s with
/// bounded concurrency and partial-failure isolation.
#[workflow]
pub struct BatchExtractionWorkflow {
    input: BatchExtractionWorkflowInput,
    progress: BatchProgressState,
}

#[workflow_methods]
impl BatchExtractionWorkflow {
    #[init]
    pub fn new(_ctx: &WorkflowContextView, input: BatchExtractionWorkflowInput) -> Self {
        let total = input.items.len();
        Self {
            input,
            progress: BatchProgressState {
                total,
                completed: 0,
                succeeded: 0,
                failed: 0,
            },
        }
    }

    #[query(name = "get_progress")]
    pub fn get_progress(&self, _ctx: &WorkflowContextView) -> BatchProgressState {
        self.progress.clone()
    }

    #[run(name = "xberg.BatchExtractionWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<BatchExtractionWorkflowOutput> {
        let parent_id = ctx.workflow_id().to_string();
        let input = ctx.state(|s| s.input.clone());
        let max_concurrency = input.max_concurrency.max(1);

        let mut outcomes = Vec::with_capacity(input.items.len());
        let mut succeeded = 0usize;
        let mut failed = 0usize;

        for (chunk_idx, chunk) in input.items.chunks(max_concurrency).enumerate() {
            let base_index = chunk_idx * max_concurrency;
            let mut started_children = Vec::with_capacity(chunk.len());

            for (offset, item) in chunk.iter().enumerate() {
                let index = base_index + offset;
                let child_wf_id = format!("{parent_id}-item-{index}");
                let child_input = ExtractionWorkflowInput {
                    input_s3_uri: item.input_s3_uri.clone(),
                    declared_mime: item.declared_mime.clone(),
                    filename: item.filename.clone(),
                    config: item.config_override.clone().unwrap_or_else(|| input.config.clone()),
                    layout_pages: item.layout_pages.clone(),
                    queues: input.queues.clone(),
                };
                let child_opts = ChildWorkflowOptions::builder()
                    .workflow_id(child_wf_id.clone())
                    .task_queue(input.queues.cpu.clone())
                    .parent_close_policy(ParentClosePolicy::RequestCancel)
                    .build();

                started_children.push((
                    index,
                    child_wf_id,
                    ctx.start_child_workflow(DocumentExtractionWorkflow::run, child_input, child_opts),
                ));
            }

            let start_results = join_all(started_children.into_iter().map(|(index, child_wf_id, fut)| async move {
                (index, child_wf_id, fut.await)
            }))
            .await;

            let mut result_futures = Vec::with_capacity(start_results.len());
            for (index, child_wf_id, start_res) in start_results {
                match start_res {
                    Ok(started) => {
                        result_futures.push((index, child_wf_id, Ok(started)));
                    }
                    Err(err) => {
                        result_futures.push((index, child_wf_id, Err(err.to_string())));
                    }
                }
            }

            let batch_chunk_outcomes = join_all(result_futures.into_iter().map(|(index, child_wf_id, res)| async move {
                match res {
                    Ok(started) => match started.result().await {
                        Ok(output) => BatchItemOutcome {
                            index,
                            workflow_id: child_wf_id,
                            output: Some(output),
                            error: None,
                        },
                        Err(err) => BatchItemOutcome {
                            index,
                            workflow_id: child_wf_id,
                            output: None,
                            error: Some(err.to_string()),
                        },
                    },
                    Err(err_msg) => BatchItemOutcome {
                        index,
                        workflow_id: child_wf_id,
                        output: None,
                        error: Some(err_msg),
                    },
                }
            }))
            .await;

            for outcome in batch_chunk_outcomes {
                if outcome.output.is_some() {
                    succeeded += 1;
                } else {
                    failed += 1;
                }
                outcomes.push(outcome);
            }

            ctx.state_mut(|s| {
                s.progress.completed = succeeded + failed;
                s.progress.succeeded = succeeded;
                s.progress.failed = failed;
            });
        }

        outcomes.sort_by_key(|o| o.index);

        Ok(BatchExtractionWorkflowOutput {
            workflow_id: parent_id,
            items: outcomes,
            succeeded,
            failed,
        })
    }
}

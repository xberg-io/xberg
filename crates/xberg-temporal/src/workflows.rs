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
    ArchiveChildOutcome, BatchExtractionWorkflowInput, BatchExtractionWorkflowOutput, BatchItemOutcome,
    BatchProgressState, ChunkTextWorkflowInput, ChunkTextWorkflowOutput, EmbedTextWorkflowInput,
    EmbedTextWorkflowOutput, EmbeddedImageOcrActivityInput, ExtractFormatActivityInput, ExtractionWorkflowInput,
    ExtractionWorkflowOutput, FetchUrlActivityInput, FinalizeActivityInput, IngestPlanActivityInput,
    MergeArchiveChildrenActivityInput, MergeUrlResultsActivityInput, PostProcessActivityInput,
    StructuredLlmActivityInput, UnpackArchiveActivityInput, UrlChildOutcome, UrlIngestionWorkflowInput,
    UrlIngestionWorkflowOutput, WorkflowProgressState, WorkflowStage,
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
        // Stage 2: Extract format OR Archive Unpack + Child Workflow Fan-Out
        // -------------------------------------------------------------------
        let (snapshot_key, needs_embedded_image_ocr) = if ingest.plan.is_archive_fanout {
            ctx.state_mut(|s| s.progress.stage = WorkflowStage::UnpackingArchive);

            let unpack_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(300))
                .task_queue(input.queues.cpu.clone())
                .heartbeat_timeout(Duration::from_secs(45))
                .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
                .retry_policy(cpu_retry_policy())
                .build();

            let unpacked = ctx
                .execute_activity(
                    XbergActivities::unpack_archive,
                    UnpackArchiveActivityInput {
                        workflow_id: workflow_id.clone(),
                        run_id: run_id.clone(),
                        input_s3_uri: input.input_s3_uri.clone(),
                        mime_type: ingest.plan.mime_type.clone(),
                        config: input.config.clone(),
                    },
                    unpack_opts,
                )
                .await
                .map_err(|e| {
                    ctx.state_mut(|s| {
                        s.progress.stage = WorkflowStage::Failed;
                        s.progress.message = Some(e.to_string());
                    });
                    e
                })?;

            // Fan out each archive entry as an independent child DocumentExtractionWorkflow
            // (with bounded concurrency and decremented max_archive_depth for nested archives).
            ctx.state_mut(|s| s.progress.stage = WorkflowStage::Extracting);
            let mut child_outcomes = Vec::with_capacity(unpacked.entries.len());
            let mut child_config = input.config.clone();
            child_config.max_archive_depth = input.config.max_archive_depth.saturating_sub(1);

            for (chunk_idx, chunk) in unpacked.entries.chunks(16).enumerate() {
                let base_idx = chunk_idx * 16;
                let mut starts = Vec::with_capacity(chunk.len());
                for (offset, entry) in chunk.iter().enumerate() {
                    let idx = base_idx + offset;
                    let child_wf_id = format!("{workflow_id}-arc-{idx}");
                    let child_input = ExtractionWorkflowInput {
                        input_s3_uri: entry.input_s3_uri.clone(),
                        declared_mime: Some(entry.mime_type.clone()),
                        filename: Some(entry.path.clone()),
                        config: child_config.clone(),
                        layout_pages: None,
                        queues: input.queues.clone(),
                    };
                    let child_opts = ChildWorkflowOptions::builder()
                        .workflow_id(child_wf_id)
                        .task_queue(input.queues.cpu.clone())
                        .parent_close_policy(ParentClosePolicy::RequestCancel)
                        .build();
                    starts.push((
                        entry.path.clone(),
                        entry.mime_type.clone(),
                        ctx.start_child_workflow(DocumentExtractionWorkflow::run, child_input, child_opts),
                    ));
                }

                let started_list = join_all(starts.into_iter().map(|(path, mime, fut)| async move {
                    (path, mime, fut.await)
                }))
                .await;

                let chunk_outcomes = join_all(started_list.into_iter().map(|(path, mime, res)| async move {
                    match res {
                        Ok(started) => match started.result().await {
                            Ok(out) => ArchiveChildOutcome {
                                path,
                                mime_type: mime,
                                result_s3_uri: Some(out.result_s3_uri),
                                error: None,
                            },
                            Err(e) => ArchiveChildOutcome {
                                path,
                                mime_type: mime,
                                result_s3_uri: None,
                                error: Some(e.to_string()),
                            },
                        },
                        Err(e) => ArchiveChildOutcome {
                            path,
                            mime_type: mime,
                            result_s3_uri: None,
                            error: Some(e.to_string()),
                        },
                    }
                }))
                .await;
                child_outcomes.extend(chunk_outcomes);
            }

            ctx.state_mut(|s| s.progress.stage = WorkflowStage::MergingResults);
            let merge_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(300))
                .task_queue(input.queues.cpu.clone())
                .retry_policy(cpu_retry_policy())
                .build();
            let merged = ctx
                .execute_activity(
                    XbergActivities::merge_archive_children,
                    MergeArchiveChildrenActivityInput {
                        workflow_id: workflow_id.clone(),
                        run_id: run_id.clone(),
                        skeleton_snapshot_s3_key: unpacked.skeleton_snapshot_s3_key,
                        children: child_outcomes,
                    },
                    merge_opts,
                )
                .await
                .map_err(|e| {
                    ctx.state_mut(|s| {
                        s.progress.stage = WorkflowStage::Failed;
                        s.progress.message = Some(e.to_string());
                    });
                    e
                })?;

            (merged.snapshot_s3_key, false)
        } else {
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
            (extracted.snapshot_s3_key, extracted.needs_embedded_image_ocr)
        };

        // -------------------------------------------------------------------
        // Stage 3 (conditional): Embedded image OCR on xberg-ocr queue
        // -------------------------------------------------------------------
        let snapshot_key = if needs_embedded_image_ocr {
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
                        snapshot_s3_key: snapshot_key,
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
            snapshot_key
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

/// URL ingestion & web crawling Temporal workflow.
///
/// Fetches/crawls an `http(s)://` URL via `xberg.fetch_url` (`crawlberg`), stages every
/// scraped page and downloaded document to S3/MinIO, fans out child
/// [`DocumentExtractionWorkflow`]s in parallel, and merges the combined result.
#[workflow]
pub struct UrlIngestionWorkflow {
    input: UrlIngestionWorkflowInput,
    progress: WorkflowProgressState,
}

#[workflow_methods]
impl UrlIngestionWorkflow {
    #[init]
    pub fn new(_ctx: &WorkflowContextView, input: UrlIngestionWorkflowInput) -> Self {
        Self {
            input,
            progress: WorkflowProgressState::default(),
        }
    }

    #[query(name = "get_progress")]
    pub fn get_progress(&self, _ctx: &WorkflowContextView) -> WorkflowProgressState {
        self.progress.clone()
    }

    #[run(name = "xberg.UrlIngestionWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<UrlIngestionWorkflowOutput> {
        let workflow_id = ctx.workflow_id().to_string();
        let input = ctx.state(|s| s.input.clone());
        let max_concurrency = input.max_concurrency.max(1);

        ctx.state_mut(|s| s.progress.stage = WorkflowStage::FetchingUrl);

        let fetch_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(600))
            .task_queue(input.queues.cpu.clone())
            .heartbeat_timeout(Duration::from_secs(60))
            .cancellation_type(ActivityCancellationType::WaitCancellationCompleted)
            .retry_policy(cpu_retry_policy())
            .build();

        let fetched = ctx
            .execute_activity(
                XbergActivities::fetch_url,
                FetchUrlActivityInput {
                    url: input.url.clone(),
                    config: input.config.clone(),
                },
                fetch_opts,
            )
            .await
            .map_err(|e| {
                ctx.state_mut(|s| {
                    s.progress.stage = WorkflowStage::Failed;
                    s.progress.message = Some(e.to_string());
                });
                e
            })?;

        ctx.state_mut(|s| s.progress.stage = WorkflowStage::Extracting);
        let mut child_outcomes = Vec::with_capacity(fetched.items.len());

        for (chunk_idx, chunk) in fetched.items.chunks(max_concurrency).enumerate() {
            let base_idx = chunk_idx * max_concurrency;
            let mut starts = Vec::with_capacity(chunk.len());
            for (offset, item) in chunk.iter().enumerate() {
                let idx = base_idx + offset;
                let child_wf_id = format!("{workflow_id}-url-{idx}");
                let child_input = ExtractionWorkflowInput {
                    input_s3_uri: item.input_s3_uri.clone(),
                    declared_mime: item.mime_type.clone(),
                    filename: item.filename.clone(),
                    config: input.config.clone(),
                    layout_pages: None,
                    queues: input.queues.clone(),
                };
                let child_opts = ChildWorkflowOptions::builder()
                    .workflow_id(child_wf_id)
                    .task_queue(input.queues.cpu.clone())
                    .parent_close_policy(ParentClosePolicy::RequestCancel)
                    .build();
                starts.push((
                    idx,
                    item.source_url.clone(),
                    item.is_downloaded_document,
                    item.status_code,
                    ctx.start_child_workflow(DocumentExtractionWorkflow::run, child_input, child_opts),
                ));
            }

            let started_list = join_all(starts.into_iter().map(|(idx, url, is_doc, status, fut)| async move {
                (idx, url, is_doc, status, fut.await)
            }))
            .await;

            let outcomes = join_all(started_list.into_iter().map(|(idx, url, is_doc, status, res)| async move {
                match res {
                    Ok(started) => match started.result().await {
                        Ok(out) => UrlChildOutcome {
                            index: idx,
                            source_url: url,
                            is_downloaded_document: is_doc,
                            status_code: status,
                            result_s3_uri: Some(out.result_s3_uri),
                            error: None,
                        },
                        Err(e) => UrlChildOutcome {
                            index: idx,
                            source_url: url,
                            is_downloaded_document: is_doc,
                            status_code: status,
                            result_s3_uri: None,
                            error: Some(e.to_string()),
                        },
                    },
                    Err(e) => UrlChildOutcome {
                        index: idx,
                        source_url: url,
                        is_downloaded_document: is_doc,
                        status_code: status,
                        result_s3_uri: None,
                        error: Some(e.to_string()),
                    },
                }
            }))
            .await;
            child_outcomes.extend(outcomes);
        }

        ctx.state_mut(|s| s.progress.stage = WorkflowStage::MergingResults);
        let merge_opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(180))
            .task_queue(input.queues.cpu.clone())
            .retry_policy(cpu_retry_policy())
            .build();

        let merged = ctx
            .execute_activity(
                XbergActivities::merge_url_results,
                MergeUrlResultsActivityInput {
                    workflow_id: workflow_id.clone(),
                    source_url: input.url,
                    children: child_outcomes,
                    crawl_final_urls: fetched.crawl_final_urls,
                    crawl_redirect_count: fetched.crawl_redirect_count,
                    crawl_unique_normalized_urls: fetched.crawl_unique_normalized_urls,
                    pages_crawled: fetched.pages_crawled,
                    documents_downloaded: fetched.documents_downloaded,
                    crawl_error: fetched.crawl_error,
                },
                merge_opts,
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
            s.progress.result_s3_uri = Some(merged.result_s3_uri.clone());
        });

        Ok(UrlIngestionWorkflowOutput {
            workflow_id,
            result_s3_uri: merged.result_s3_uri,
            succeeded: merged.succeeded,
            failed: merged.failed,
        })
    }
}

/// Standalone text chunking Temporal workflow (`xberg-cpu` queue).
#[workflow]
pub struct ChunkTextWorkflow {
    input: ChunkTextWorkflowInput,
}

#[workflow_methods]
impl ChunkTextWorkflow {
    #[init]
    pub fn new(_ctx: &WorkflowContextView, input: ChunkTextWorkflowInput) -> Self {
        Self { input }
    }

    #[run(name = "xberg.ChunkTextWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<ChunkTextWorkflowOutput> {
        let input = ctx.state(|s| s.input.clone());
        let opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(120))
            .task_queue(input.queues.cpu.clone())
            .retry_policy(cpu_retry_policy())
            .build();
        let out = ctx.execute_activity(XbergActivities::chunk_text, input, opts).await?;
        Ok(out)
    }
}

/// Standalone text embedding Temporal workflow (`xberg-embed` queue).
#[workflow]
pub struct EmbedTextWorkflow {
    input: EmbedTextWorkflowInput,
}

#[workflow_methods]
impl EmbedTextWorkflow {
    #[init]
    pub fn new(_ctx: &WorkflowContextView, input: EmbedTextWorkflowInput) -> Self {
        Self { input }
    }

    #[run(name = "xberg.EmbedTextWorkflow")]
    pub async fn run(ctx: &mut WorkflowContext<Self>) -> WorkflowResult<EmbedTextWorkflowOutput> {
        let input = ctx.state(|s| s.input.clone());
        let opts = ActivityOptions::with_start_to_close_timeout(Duration::from_secs(600))
            .task_queue(input.queues.embed.clone())
            .heartbeat_timeout(Duration::from_secs(60))
            .retry_policy(embed_retry_policy())
            .build();
        let out = ctx.execute_activity(XbergActivities::embed_texts, input, opts).await?;
        Ok(out)
    }
}

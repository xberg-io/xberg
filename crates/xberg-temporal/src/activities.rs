//! Temporal Activity implementations wrapping Xberg's pure pipeline stages.
//!
//! Each activity:
//! 1. Bridges Temporal's [`ActivityContext`] cancellation into Xberg's [`CancellationToken`].
//! 2. Spawns a background heartbeat task for long-running stages so worker crashes/OOMs
//!    are detected quickly without false timeouts during large PDF/OCR/embedding runs.
//! 3. Reads/writes all heavy payloads via [`BlobStore`] (S3/MinIO).
//! 4. Converts errors through [`TemporalPipelineError::into_activity_error`] so permanent
//!    failures fail fast and transient failures retry cleanly.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use temporalio_macros::activities;
use temporalio_sdk::activities::{ActivityContext, ActivityError};
use xberg::cancellation::CancellationToken;
use xberg::core::config::{ExtractionConfig, ExtractionErrorItem, ExtractionResult, ExtractionSummary};
use xberg::core::pipeline::stages::{
    PostProcessStageOutput, StructuredLlmStageOutput, stage_chunk_embed_finalize, stage_extract_format,
    stage_fetch_url, stage_ingest_and_plan, stage_postprocess_redact_render, stage_process_embedded_images,
    stage_structured_llm_extract,
};
use xberg::types::{ArchiveEntry, ProcessingWarning};

use crate::error::{TemporalPipelineError, TemporalResult};
use crate::snapshot::PipelineSnapshot;
use crate::storage::{BlobStore, keys};
#[cfg(feature = "archives")]
use crate::types::StagedArchiveEntry;
use crate::types::{
    ChunkTextWorkflowInput, ChunkTextWorkflowOutput, EmbedTextWorkflowInput, EmbedTextWorkflowOutput,
    EmbeddedImageOcrActivityInput, EmbeddedImageOcrActivityOutput, ExtractFormatActivityInput,
    ExtractFormatActivityOutput, FetchUrlActivityInput, FetchUrlActivityOutput, FinalizeActivityInput,
    FinalizeActivityOutput, IngestPlanActivityInput, IngestPlanActivityOutput, MergeArchiveChildrenActivityInput,
    MergeArchiveChildrenActivityOutput, MergeUrlResultsActivityInput, MergeUrlResultsActivityOutput,
    PostProcessActivityInput, PostProcessActivityOutput, StagedUrlItem, StructuredLlmActivityInput,
    StructuredLlmActivityOutput, UnpackArchiveActivityInput, UnpackArchiveActivityOutput,
};

/// Interval between automatic activity heartbeats during long-running stages.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// Activity host registered on Temporal workers.
#[derive(Clone)]
pub struct XbergActivities {
    store: Arc<dyn BlobStore>,
}

impl XbergActivities {
    /// Create a new activity host backed by `store`.
    pub fn new(store: Arc<dyn BlobStore>) -> Self {
        Self { store }
    }

    /// Access the underlying blob store.
    pub fn store(&self) -> &Arc<dyn BlobStore> {
        &self.store
    }
}

/// Bind Temporal's activity cancellation to an Xberg [`CancellationToken`] and emit
/// periodic heartbeats while the returned guard is alive.
struct ActivityLifecycleGuard {
    cancel_watcher: tokio::task::JoinHandle<()>,
    heartbeat_task: tokio::task::JoinHandle<()>,
}

impl Drop for ActivityLifecycleGuard {
    fn drop(&mut self) {
        self.cancel_watcher.abort();
        self.heartbeat_task.abort();
    }
}

fn attach_lifecycle(
    ctx: &ActivityContext,
    stage_name: &'static str,
    config: &mut ExtractionConfig,
) -> ActivityLifecycleGuard {
    let xberg_token = CancellationToken::new();
    config.cancel_token = Some(xberg_token.clone());

    let ctx_cancel = ctx.clone();
    let cancel_watcher = tokio::spawn(async move {
        ctx_cancel.cancelled().await;
        xberg_token.cancel();
    });

    let ctx_hb = ctx.clone();
    let heartbeat_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
        interval.tick().await;
        loop {
            interval.tick().await;
            if ctx_hb.is_cancelled() {
                break;
            }
            let _ = ctx_hb.record_heartbeat(stage_name.to_string()).await;
        }
    });

    ActivityLifecycleGuard {
        cancel_watcher,
        heartbeat_task,
    }
}

fn encode_zstd_msgpack<T: serde::Serialize>(value: &T) -> TemporalResult<Bytes> {
    let raw = rmp_serde::to_vec_named(value)
        .map_err(|e| TemporalPipelineError::Codec(format!("MessagePack encode failed: {e}")))?;
    let compressed = zstd::encode_all(raw.as_slice(), 3)
        .map_err(|e| TemporalPipelineError::Codec(format!("zstd compress failed: {e}")))?;
    Ok(Bytes::from(compressed))
}

fn decode_zstd_msgpack<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> TemporalResult<T> {
    let raw = zstd::decode_all(bytes)
        .map_err(|e| TemporalPipelineError::Codec(format!("zstd decompress failed: {e}")))?;
    rmp_serde::from_slice(&raw)
        .map_err(|e| TemporalPipelineError::Codec(format!("MessagePack decode failed: {e}")))
}

#[activities]
impl XbergActivities {
    /// **Activity 1 (`xberg-cpu`):** Validate config, detect MIME, compute cache key,
    /// and short-circuit on S3 content-addressed cache hit.
    #[activity(name = "xberg.ingest_and_plan")]
    pub async fn ingest_and_plan(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: IngestPlanActivityInput,
    ) -> Result<IngestPlanActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "ingest_and_plan", &mut input.config);
        self.ingest_and_plan_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Activity 2 (`xberg-cpu` or `xberg-ocr`):** Extract format from S3 bytes into a
    /// lossless compressed `PipelineSnapshot` with offloaded image blobs.
    #[activity(name = "xberg.extract_format")]
    pub async fn extract_format(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: ExtractFormatActivityInput,
    ) -> Result<ExtractFormatActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "extract_format", &mut input.config);
        let _ = ctx.record_heartbeat("extract_format:start".to_string()).await;
        self.extract_format_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Activity 3 (`xberg-ocr`):** Run OCR on offloaded embedded images and fold text
    /// back into the `PipelineSnapshot`.
    #[activity(name = "xberg.process_embedded_images")]
    pub async fn process_embedded_images(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: EmbeddedImageOcrActivityInput,
    ) -> Result<EmbeddedImageOcrActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "process_embedded_images", &mut input.config);
        let _ = ctx.record_heartbeat("process_embedded_images:start".to_string()).await;
        self.process_embedded_images_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Activity 4 (`xberg-cpu`):** Run atomic post-processing, redaction (with witness
    /// sealing), validation, NFC normalization, and rendering preparation.
    #[activity(name = "xberg.postprocess_redact_render")]
    pub async fn postprocess_redact_render(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: PostProcessActivityInput,
    ) -> Result<PostProcessActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "postprocess_redact_render", &mut input.config);
        self.postprocess_redact_render_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Activity 5 (`xberg-llm`):** Run `liter-llm` schema-driven structured extraction
    /// against the plain, redacted document content.
    #[activity(name = "xberg.structured_llm_extract")]
    pub async fn structured_llm_extract(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: StructuredLlmActivityInput,
    ) -> Result<StructuredLlmActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "structured_llm_extract", &mut input.config);
        let _ = ctx.record_heartbeat("structured_llm_extract:start".to_string()).await;
        self.structured_llm_extract_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Activity 6 (`xberg-embed` or `xberg-cpu`):** Finalize output format, run final
    /// chunking + embeddings/reranking, persist `ExtractionResult` to S3, and update cache.
    #[activity(name = "xberg.chunk_embed_finalize")]
    pub async fn chunk_embed_finalize(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: FinalizeActivityInput,
    ) -> Result<FinalizeActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "chunk_embed_finalize", &mut input.config);
        let _ = ctx.record_heartbeat("chunk_embed_finalize:start".to_string()).await;
        self.chunk_embed_finalize_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **URL Activity 1 (`xberg-cpu`):** Fetch or crawl an `http(s)://` URL via `crawlberg`
    /// and stage every scraped page / downloaded document into S3/MinIO.
    #[activity(name = "xberg.fetch_url")]
    pub async fn fetch_url(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: FetchUrlActivityInput,
    ) -> Result<FetchUrlActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "fetch_url", &mut input.config);
        let _ = ctx.record_heartbeat("fetch_url:start".to_string()).await;
        self.fetch_url_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **URL Activity 2 (`xberg-cpu`):** Aggregate child document extraction results from a
    /// URL scrape/crawl into a single persisted `ExtractionResult` in S3/MinIO.
    #[activity(name = "xberg.merge_url_results")]
    pub async fn merge_url_results(
        self: Arc<Self>,
        _ctx: ActivityContext,
        input: MergeUrlResultsActivityInput,
    ) -> Result<MergeUrlResultsActivityOutput, ActivityError> {
        self.merge_url_results_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Archive Activity 1 (`xberg-cpu`):** Unpack ZIP/TAR/7z/GZIP with zip-bomb & security
    /// limits, save parent skeleton snapshot, and stage every extractable entry to S3/MinIO.
    #[activity(name = "xberg.unpack_archive")]
    pub async fn unpack_archive(
        self: Arc<Self>,
        ctx: ActivityContext,
        mut input: UnpackArchiveActivityInput,
    ) -> Result<UnpackArchiveActivityOutput, ActivityError> {
        let _guard = attach_lifecycle(&ctx, "unpack_archive", &mut input.config);
        let _ = ctx.record_heartbeat("unpack_archive:start".to_string()).await;
        self.unpack_archive_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Archive Activity 2 (`xberg-cpu`):** Hydrate completed child archive entries from
    /// S3/MinIO into the parent archive's `PipelineSnapshot` before post-processing.
    #[activity(name = "xberg.merge_archive_children")]
    pub async fn merge_archive_children(
        self: Arc<Self>,
        _ctx: ActivityContext,
        input: MergeArchiveChildrenActivityInput,
    ) -> Result<MergeArchiveChildrenActivityOutput, ActivityError> {
        self.merge_archive_children_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Standalone Chunk Activity (`xberg-cpu`):** Split staged UTF-8 text into chunks
    /// and store the JSON chunks array in S3/MinIO.
    #[activity(name = "xberg.chunk_text")]
    pub async fn chunk_text(
        self: Arc<Self>,
        _ctx: ActivityContext,
        input: ChunkTextWorkflowInput,
    ) -> Result<ChunkTextWorkflowOutput, ActivityError> {
        self.chunk_text_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }

    /// **Standalone Embed Activity (`xberg-embed`):** Compute embeddings for staged texts
    /// and store the JSON vectors in S3/MinIO.
    #[activity(name = "xberg.embed_texts")]
    pub async fn embed_texts(
        self: Arc<Self>,
        ctx: ActivityContext,
        input: EmbedTextWorkflowInput,
    ) -> Result<EmbedTextWorkflowOutput, ActivityError> {
        let _ = ctx.record_heartbeat("embed_texts:start".to_string()).await;
        self.embed_texts_inner(input)
            .await
            .map_err(TemporalPipelineError::into_activity_error)
    }
}

// Pure, directly unit-testable inner stage runners (no Temporal runtime needed in unit tests).
impl XbergActivities {
    pub async fn ingest_and_plan_inner(
        &self,
        input: IngestPlanActivityInput,
    ) -> TemporalResult<IngestPlanActivityOutput> {
        let key = self.store.resolve_key(&input.input_s3_uri)?;
        let raw = self.store.get_bytes(&key).await?;
        let plan = stage_ingest_and_plan(&raw, input.declared_mime.as_deref(), &input.config)?;

        if plan.cacheable {
            let cache_obj_key = keys::result_cache(&plan.cache_key);
            if let Some(compressed) = self.store.get_bytes_optional(&cache_obj_key).await?
                && let Ok(raw_json) = zstd::decode_all(compressed.as_ref())
                && let Ok(cached_result) = serde_json::from_slice::<ExtractionResult>(&raw_json)
            {
                let result_key = keys::final_result(&input.workflow_id);
                let obj_ref = self.store.put_bytes(&result_key, Bytes::from(raw_json)).await?;
                let warnings_count = cached_result
                    .results
                    .iter()
                    .map(|d| d.processing_warnings.len())
                    .sum();
                return Ok(IngestPlanActivityOutput {
                    plan,
                    cached_result_s3_uri: Some(obj_ref.to_s3_uri()),
                    cached_warnings_count: warnings_count,
                });
            }
        }

        Ok(IngestPlanActivityOutput {
            plan,
            cached_result_s3_uri: None,
            cached_warnings_count: 0,
        })
    }

    pub async fn extract_format_inner(
        &self,
        input: ExtractFormatActivityInput,
    ) -> TemporalResult<ExtractFormatActivityOutput> {
        let key = self.store.resolve_key(&input.input_s3_uri)?;
        let raw = self.store.get_bytes(&key).await?;

        let extracted = stage_extract_format(&raw, &input.mime_type, &input.config, input.layout_pages).await?;
        let element_count = extracted.document.elements.len();
        let mut snapshot = PipelineSnapshot::from_document(extracted.document, extracted.builtin_html_origin);
        let offloaded_images = snapshot
            .offload_images(&self.store, &input.workflow_id, &input.run_id)
            .await?;

        let snap_key = keys::stage_snapshot(&input.workflow_id, &input.run_id, "extract");
        let saved_key = snapshot.save_to_store(&self.store, &snap_key).await?;

        Ok(ExtractFormatActivityOutput {
            snapshot_s3_key: saved_key,
            needs_embedded_image_ocr: extracted.needs_embedded_image_ocr,
            offloaded_images,
            element_count,
        })
    }

    pub async fn process_embedded_images_inner(
        &self,
        input: EmbeddedImageOcrActivityInput,
    ) -> TemporalResult<EmbeddedImageOcrActivityOutput> {
        let mut snapshot = PipelineSnapshot::load_from_store(&self.store, &input.snapshot_s3_key).await?;
        snapshot.hydrate_images(&self.store).await?;
        let (mut doc, builtin_html_origin) = snapshot.into_document();

        let summary = stage_process_embedded_images(&mut doc, &input.config).await?;

        let mut updated = PipelineSnapshot::from_document(doc, builtin_html_origin);
        updated
            .offload_images(&self.store, &input.workflow_id, &input.run_id)
            .await?;
        let snap_key = keys::stage_snapshot(&input.workflow_id, &input.run_id, "images_ocr");
        let saved_key = updated.save_to_store(&self.store, &snap_key).await?;

        Ok(EmbeddedImageOcrActivityOutput {
            snapshot_s3_key: saved_key,
            summary,
        })
    }

    pub async fn postprocess_redact_render_inner(
        &self,
        input: PostProcessActivityInput,
    ) -> TemporalResult<PostProcessActivityOutput> {
        let mut snapshot = PipelineSnapshot::load_from_store(&self.store, &input.snapshot_s3_key).await?;
        // Only hydrate raw image bytes if the caller requested image retention or image re-encoding.
        let needs_image_bytes = input.config.images.as_ref().is_some_and(|i| i.extract_images)
            || input.config.captioning.is_some();
        if needs_image_bytes {
            snapshot.hydrate_images(&self.store).await?;
        }
        let (doc, builtin_html_origin) = snapshot.into_document();

        let post = stage_postprocess_redact_render(doc, builtin_html_origin, &input.config).await?;
        let content_len = post.document.content.len();

        let post_key = keys::stage_snapshot(&input.workflow_id, &input.run_id, "postprocess");
        let encoded = encode_zstd_msgpack(&post)?;
        let obj_ref = self.store.put_bytes(&post_key, encoded).await?;

        Ok(PostProcessActivityOutput {
            postprocess_s3_key: obj_ref.key,
            content_len,
        })
    }

    pub async fn structured_llm_extract_inner(
        &self,
        input: StructuredLlmActivityInput,
    ) -> TemporalResult<StructuredLlmActivityOutput> {
        let post_bytes = self.store.get_bytes(&input.postprocess_s3_key).await?;
        let post: PostProcessStageOutput = decode_zstd_msgpack(&post_bytes)?;

        let llm_out = stage_structured_llm_extract(&post.document.content, &input.config).await?;
        let has_structured_output = llm_out.structured_output.is_some();

        let llm_key = keys::stage_snapshot(&input.workflow_id, &input.run_id, "structured_llm");
        let encoded = encode_zstd_msgpack(&llm_out)?;
        let obj_ref = self.store.put_bytes(&llm_key, encoded).await?;

        Ok(StructuredLlmActivityOutput {
            llm_output_s3_key: obj_ref.key,
            has_structured_output,
        })
    }

    pub async fn chunk_embed_finalize_inner(
        &self,
        input: FinalizeActivityInput,
    ) -> TemporalResult<FinalizeActivityOutput> {
        let post_bytes = self.store.get_bytes(&input.postprocess_s3_key).await?;
        let post: PostProcessStageOutput = decode_zstd_msgpack(&post_bytes)?;

        let llm = match input.llm_output_s3_key.as_deref() {
            Some(key) => {
                let bytes = self.store.get_bytes(key).await?;
                Some(decode_zstd_msgpack::<StructuredLlmStageOutput>(&bytes)?)
            }
            None => None,
        };

        let doc = stage_chunk_embed_finalize(post, llm, &input.config)?;
        let warnings_count = doc.processing_warnings.len();
        let chunks_count = doc.chunks.as_ref().map_or(0, Vec::len);

        let result = ExtractionResult::single(doc);
        let result_json = serde_json::to_vec(&result)
            .map_err(|e| TemporalPipelineError::Codec(format!("result JSON encode failed: {e}")))?;

        let result_key = keys::final_result(&input.workflow_id);
        let result_ref = self
            .store
            .put_bytes(&result_key, Bytes::from(result_json.clone()))
            .await?;

        if input.cacheable {
            if let Ok(compressed) = zstd::encode_all(result_json.as_slice(), 3) {
                let cache_obj_key = keys::result_cache(&input.cache_key);
                if let Err(err) = self
                    .store
                    .put_bytes(&cache_obj_key, Bytes::from(compressed))
                    .await
                {
                    tracing::warn!(key = %cache_obj_key, error = %err, "failed to populate S3 result cache");
                }
            }
        }

        Ok(FinalizeActivityOutput {
            result_s3_uri: result_ref.to_s3_uri(),
            warnings_count,
            chunks_count,
        })
    }

    pub async fn fetch_url_inner(&self, input: FetchUrlActivityInput) -> TemporalResult<FetchUrlActivityOutput> {
        let fetched = stage_fetch_url(&input.url, &input.config).await?;
        let mut items = Vec::with_capacity(fetched.items.len());
        for item in fetched.items {
            let (obj_ref, _) = self.store.stage_input_bytes(Bytes::from(item.bytes)).await?;
            items.push(StagedUrlItem {
                input_s3_uri: obj_ref.to_s3_uri(),
                mime_type: item.mime_type,
                filename: item.filename,
                source_url: item.source_url,
                is_downloaded_document: item.is_downloaded_document,
                status_code: item.status_code,
            });
        }
        Ok(FetchUrlActivityOutput {
            items,
            crawl_final_urls: fetched.crawl_final_urls,
            crawl_redirect_count: fetched.crawl_redirect_count,
            crawl_unique_normalized_urls: fetched.crawl_unique_normalized_urls,
            pages_crawled: fetched.pages_crawled,
            documents_downloaded: fetched.documents_downloaded,
            crawl_error: fetched.crawl_error,
        })
    }

    pub async fn merge_url_results_inner(
        &self,
        input: MergeUrlResultsActivityInput,
    ) -> TemporalResult<MergeUrlResultsActivityOutput> {
        let mut results = Vec::new();
        let mut errors = Vec::new();

        for child in input.children {
            if let Some(ref uri) = child.result_s3_uri {
                let key = self.store.resolve_key(uri)?;
                let raw = self.store.get_bytes(&key).await?;
                let mut child_res: ExtractionResult = serde_json::from_slice(&raw)
                    .map_err(|e| TemporalPipelineError::Codec(format!("child result JSON decode failed: {e}")))?;
                for doc in &mut child_res.results {
                    doc.metadata.additional.insert(
                        std::borrow::Cow::Borrowed("source_url"),
                        serde_json::json!(child.source_url),
                    );
                    if let Some(code) = child.status_code {
                        doc.metadata.additional.insert(
                            std::borrow::Cow::Borrowed("status_code"),
                            serde_json::json!(code),
                        );
                    }
                    doc.metadata.additional.insert(
                        std::borrow::Cow::Borrowed("source_kind"),
                        serde_json::json!(if child.is_downloaded_document {
                            "url_document"
                        } else {
                            "url_page"
                        }),
                    );
                }
                results.append(&mut child_res.results);
                errors.append(&mut child_res.errors);
            } else {
                errors.push(ExtractionErrorItem {
                    index: child.index,
                    code: 1017,
                    error_type: "workflow_error".to_string(),
                    source: child.source_url,
                    message: child
                        .error
                        .unwrap_or_else(|| "URL child extraction workflow failed".to_string()),
                });
            }
        }

        if let Some(crawl_err) = input.crawl_error {
            errors.push(ExtractionErrorItem {
                index: 0,
                code: 1099,
                error_type: "crawl".to_string(),
                source: input.source_url,
                message: crawl_err,
            });
        }

        let succeeded = results.len();
        let failed = errors.len();
        let combined = ExtractionResult {
            results,
            errors,
            summary: ExtractionSummary {
                inputs: 1,
                results: succeeded,
                errors: failed,
                remote_urls: 1,
                pages_crawled: input.pages_crawled,
                documents_downloaded: input.documents_downloaded,
            },
            crawl_final_urls: input.crawl_final_urls,
            crawl_redirect_count: input.crawl_redirect_count,
            crawl_unique_normalized_urls: input.crawl_unique_normalized_urls,
        };

        let json_bytes = serde_json::to_vec(&combined)
            .map_err(|e| TemporalPipelineError::Codec(format!("URL result JSON encode failed: {e}")))?;
        let result_key = keys::final_result(&input.workflow_id);
        let obj_ref = self.store.put_bytes(&result_key, Bytes::from(json_bytes)).await?;

        Ok(MergeUrlResultsActivityOutput {
            result_s3_uri: obj_ref.to_s3_uri(),
            succeeded,
            failed,
        })
    }

    pub async fn unpack_archive_inner(
        &self,
        input: UnpackArchiveActivityInput,
    ) -> TemporalResult<UnpackArchiveActivityOutput> {
        #[cfg(feature = "archives")]
        {
            let key = self.store.resolve_key(&input.input_s3_uri)?;
            let raw = self.store.get_bytes(&key).await?;
            let unpacked = xberg::core::pipeline::stages::stage_unpack_archive(&raw, &input.mime_type, &input.config)?;

            let mut entries = Vec::with_capacity(unpacked.entries.len());
            for entry in unpacked.entries {
                let (obj_ref, _) = self.store.stage_input_bytes(Bytes::from(entry.bytes)).await?;
                entries.push(StagedArchiveEntry {
                    path: entry.path,
                    mime_type: entry.mime_type,
                    input_s3_uri: obj_ref.to_s3_uri(),
                });
            }

            let snapshot = PipelineSnapshot::from_document(unpacked.skeleton_doc, false);
            let snap_key = keys::stage_snapshot(&input.workflow_id, &input.run_id, "archive_skeleton");
            let saved_key = snapshot.save_to_store(&self.store, &snap_key).await?;

            Ok(UnpackArchiveActivityOutput {
                skeleton_snapshot_s3_key: saved_key,
                entries,
            })
        }
        #[cfg(not(feature = "archives"))]
        {
            let _ = input;
            Err(TemporalPipelineError::Xberg(xberg::XbergError::UnsupportedFormat(
                "Archive unpacking requires the `archives` feature".to_string(),
            )))
        }
    }

    pub async fn merge_archive_children_inner(
        &self,
        input: MergeArchiveChildrenActivityInput,
    ) -> TemporalResult<MergeArchiveChildrenActivityOutput> {
        let snapshot = PipelineSnapshot::load_from_store(&self.store, &input.skeleton_snapshot_s3_key).await?;
        let (mut doc, builtin_html) = snapshot.into_document();

        let mut merged = Vec::new();
        for child in input.children {
            if let Some(ref uri) = child.result_s3_uri {
                let key = self.store.resolve_key(uri)?;
                let raw = self.store.get_bytes(&key).await?;
                match serde_json::from_slice::<ExtractionResult>(&raw) {
                    Ok(res) => {
                        if let Some(extracted_doc) = res.results.into_iter().next() {
                            merged.push(ArchiveEntry {
                                path: child.path,
                                mime_type: child.mime_type,
                                result: Box::new(extracted_doc),
                            });
                        }
                    }
                    Err(e) => {
                        doc.processing_warnings.push(ProcessingWarning {
                            source: std::borrow::Cow::Borrowed("archive"),
                            message: std::borrow::Cow::Owned(format!(
                                "Failed to decode archive child '{}': {e}",
                                child.path
                            )),
                        });
                    }
                }
            } else if let Some(err) = child.error {
                doc.processing_warnings.push(ProcessingWarning {
                    source: std::borrow::Cow::Borrowed("archive"),
                    message: std::borrow::Cow::Owned(format!("Failed to extract archive entry '{}': {err}", child.path)),
                });
            }
        }

        let children_merged = merged.len();
        if !merged.is_empty() {
            doc.children = Some(merged);
        }

        let updated = PipelineSnapshot::from_document(doc, builtin_html);
        let snap_key = keys::stage_snapshot(&input.workflow_id, &input.run_id, "archive_merged");
        let saved_key = updated.save_to_store(&self.store, &snap_key).await?;

        Ok(MergeArchiveChildrenActivityOutput {
            snapshot_s3_key: saved_key,
            children_merged,
        })
    }

    pub async fn chunk_text_inner(&self, input: ChunkTextWorkflowInput) -> TemporalResult<ChunkTextWorkflowOutput> {
        #[cfg(feature = "chunking")]
        {
            let key = self.store.resolve_key(&input.text_s3_uri)?;
            let raw = self.store.get_bytes(&key).await?;
            let text = String::from_utf8(raw.to_vec())
                .map_err(|e| TemporalPipelineError::InvalidInput(format!("chunk input is not valid UTF-8: {e}")))?;
            let cfg: xberg::ChunkingConfig = serde_json::from_value(input.chunking_config_json)
                .map_err(|e| TemporalPipelineError::InvalidInput(format!("invalid chunking config: {e}")))?;
            let chunks = xberg::core::pipeline::stages::stage_chunk_text(&text, &cfg)?;
            let chunk_count = chunks.len();
            let out_bytes = serde_json::to_vec(&chunks)
                .map_err(|e| TemporalPipelineError::Codec(format!("chunk JSON encode failed: {e}")))?;
            let hash = blake3::hash(&out_bytes).to_hex();
            let out_ref = self
                .store
                .put_bytes(&format!("results/chunks/{hash}.json"), Bytes::from(out_bytes))
                .await?;
            Ok(ChunkTextWorkflowOutput {
                chunks_s3_uri: out_ref.to_s3_uri(),
                chunk_count,
            })
        }
        #[cfg(not(feature = "chunking"))]
        {
            let _ = input;
            Err(TemporalPipelineError::Xberg(xberg::XbergError::UnsupportedFormat(
                "Chunking requires the `chunking` feature".to_string(),
            )))
        }
    }

    pub async fn embed_texts_inner(&self, input: EmbedTextWorkflowInput) -> TemporalResult<EmbedTextWorkflowOutput> {
        #[cfg(feature = "embeddings")]
        {
            let key = self.store.resolve_key(&input.texts_s3_uri)?;
            let raw = self.store.get_bytes(&key).await?;
            let texts: Vec<String> = serde_json::from_slice(&raw)
                .map_err(|e| TemporalPipelineError::InvalidInput(format!("invalid texts JSON: {e}")))?;
            let cfg: xberg::EmbeddingConfig = serde_json::from_value(input.embedding_config_json)
                .map_err(|e| TemporalPipelineError::InvalidInput(format!("invalid embedding config: {e}")))?;
            let embeddings = tokio::task::spawn_blocking(move || {
                xberg::core::pipeline::stages::stage_embed_texts(texts, &cfg)
            })
            .await
            .map_err(|e| TemporalPipelineError::Temporal(format!("embed task join failed: {e}")))??;
            let count = embeddings.len();
            let dimensions = embeddings.first().map_or(0, Vec::len);
            let out_bytes = serde_json::to_vec(&embeddings)
                .map_err(|e| TemporalPipelineError::Codec(format!("embeddings JSON encode failed: {e}")))?;
            let hash = blake3::hash(&out_bytes).to_hex();
            let out_ref = self
                .store
                .put_bytes(&format!("results/embeddings/{hash}.json"), Bytes::from(out_bytes))
                .await?;
            Ok(EmbedTextWorkflowOutput {
                embeddings_s3_uri: out_ref.to_s3_uri(),
                count,
                dimensions,
            })
        }
        #[cfg(not(feature = "embeddings"))]
        {
            let _ = input;
            Err(TemporalPipelineError::Xberg(xberg::XbergError::UnsupportedFormat(
                "Embeddings require the `embeddings` feature".to_string(),
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::ObjectStoreBlobStore;

    #[tokio::test]
    async fn full_six_stage_pipeline_runs_end_to_end_via_in_memory_blob_store() {
        let store: Arc<dyn BlobStore> = Arc::new(ObjectStoreBlobStore::in_memory("xberg-test"));
        let activities = XbergActivities::new(Arc::clone(&store));

        let payload = Bytes::from_static(b"Hello Xberg Temporal!\nSecond paragraph.");
        let (input_ref, _) = store.stage_input_bytes(payload).await.unwrap();
        let config = ExtractionConfig::default();

        // Stage 1: ingest & plan (cache miss)
        let s1 = activities
            .ingest_and_plan_inner(IngestPlanActivityInput {
                workflow_id: "wf-test-1".to_string(),
                input_s3_uri: input_ref.to_s3_uri(),
                declared_mime: Some("text/plain".to_string()),
                config: config.clone(),
            })
            .await
            .unwrap();
        assert!(s1.cached_result_s3_uri.is_none());
        assert_eq!(s1.plan.mime_type, "text/plain");
        assert!(!s1.plan.route_extract_to_ocr_queue);

        // Stage 2: extract format
        let s2 = activities
            .extract_format_inner(ExtractFormatActivityInput {
                workflow_id: "wf-test-1".to_string(),
                run_id: "run-1".to_string(),
                input_s3_uri: input_ref.to_s3_uri(),
                mime_type: s1.plan.mime_type.clone(),
                config: config.clone(),
                layout_pages: None,
            })
            .await
            .unwrap();
        assert!(!s2.needs_embedded_image_ocr);
        assert!(s2.element_count > 0);

        // Stage 4: postprocess, redact, render
        let s4 = activities
            .postprocess_redact_render_inner(PostProcessActivityInput {
                workflow_id: "wf-test-1".to_string(),
                run_id: "run-1".to_string(),
                snapshot_s3_key: s2.snapshot_s3_key,
                config: config.clone(),
            })
            .await
            .unwrap();
        assert!(s4.content_len > 0);

        // Stage 6: finalize & populate S3 cache
        let s6 = activities
            .chunk_embed_finalize_inner(FinalizeActivityInput {
                workflow_id: "wf-test-1".to_string(),
                postprocess_s3_key: s4.postprocess_s3_key,
                llm_output_s3_key: None,
                cache_key: s1.plan.cache_key.clone(),
                cacheable: s1.plan.cacheable,
                config: config.clone(),
            })
            .await
            .unwrap();

        let result_key = store.resolve_key(&s6.result_s3_uri).unwrap();
        let result_bytes = store.get_bytes(&result_key).await.unwrap();
        let result: ExtractionResult = serde_json::from_slice(&result_bytes).unwrap();
        assert_eq!(result.results.len(), 1);
        assert!(result.results[0].content.contains("Hello Xberg Temporal!"));

        // Re-running Stage 1 with identical input & config hits S3 cache!
        let s1_cached = activities
            .ingest_and_plan_inner(IngestPlanActivityInput {
                workflow_id: "wf-test-2".to_string(),
                input_s3_uri: input_ref.to_s3_uri(),
                declared_mime: Some("text/plain".to_string()),
                config,
            })
            .await
            .unwrap();
        assert!(s1_cached.cached_result_s3_uri.is_some());
    }
}

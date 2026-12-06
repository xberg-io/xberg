//! [`xberg::engine::seams::PipelineExecutor`] implementation backed by [`XbergTemporalClient`].
//!
//! Installing `Arc::new(client)` via `xberg::engine::seams::set_global_pipeline_executor`
//! routes all Xberg entrypoints (REST API, CLI, MCP, and `xberg::extract*`) exclusively
//! through Temporal workflows and S3/MinIO storage.

use std::borrow::Cow;
use std::path::Path;
use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use xberg::core::config::{
    ExtractInput, ExtractInputKind, ExtractInputWithOptions, ExtractionConfig, ExtractionErrorItem, ExtractionResult,
    ExtractionSummary,
};
use xberg::engine::seams::{ExternalCancelOutcome, ExternalJobStatus, PipelineExecutor};
use xberg::{Result, XbergError};

use crate::client::XbergTemporalClient;
use crate::error::TemporalPipelineError;
use crate::types::BatchDocumentItem;

fn map_err(err: TemporalPipelineError) -> XbergError {
    match err {
        TemporalPipelineError::Xberg(e) => e,
        TemporalPipelineError::Config(msg) | TemporalPipelineError::InvalidInput(msg) => XbergError::validation(msg),
        TemporalPipelineError::ObjectNotFound(msg) => XbergError::validation(format!("object not found: {msg}")),
        other => XbergError::Other(other.to_string()),
    }
}

fn stamp_duration_ms(docs: &mut [xberg::types::ExtractedDocument], elapsed_ms: u64) {
    for doc in docs {
        doc.metadata.extraction_duration_ms.get_or_insert(elapsed_ms);
    }
}

fn stamp_batch_item_metadata(docs: &mut [xberg::types::ExtractedDocument], source_index: usize, elapsed_ms: u64) {
    for doc in docs {
        doc.metadata
            .additional
            .entry(Cow::Borrowed("source_index"))
            .or_insert_with(|| serde_json::json!(source_index));
        doc.metadata.extraction_duration_ms.get_or_insert(elapsed_ms);
    }
}

fn now_epoch_secs() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

fn apply_input_overrides(
    base: &ExtractionConfig,
    input: &ExtractInput,
    use_layout_for_markdown: Option<bool>,
) -> ExtractionConfig {
    let mut eff = match input.config.as_ref() {
        Some(ov) => base.with_file_overrides(ov),
        None => base.clone(),
    };
    if let Some(use_layout) = use_layout_for_markdown {
        eff.use_layout_for_markdown = use_layout;
    }
    eff
}

impl XbergTemporalClient {
    /// Resolve any [`ExtractInput`] (raw bytes, local file path, `file://` URI, or `s3://` URI)
    /// into a staged S3 URI, optional filename, and optional declared MIME type.
    async fn resolve_input_to_s3(
        &self,
        input: ExtractInput,
    ) -> Result<(String, Option<String>, Option<String>)> {
        let declared_mime = input.mime_type.clone();
        let filename_hint = input.filename.clone();
        match input.kind {
            ExtractInputKind::Bytes => {
                let bytes = input.bytes.ok_or_else(|| {
                    XbergError::validation("ExtractInput with kind=bytes is missing `bytes` payload".to_string())
                })?;
                let (obj_ref, _) = self
                    .store()
                    .stage_input_bytes(Bytes::from(bytes))
                    .await
                    .map_err(map_err)?;
                Ok((obj_ref.to_s3_uri(), filename_hint, declared_mime))
            }
            ExtractInputKind::Uri => {
                let uri = input.uri.ok_or_else(|| {
                    XbergError::validation("ExtractInput with kind=uri is missing `uri`".to_string())
                })?;

                if uri.starts_with("s3://") {
                    let _ = self.store().resolve_key(&uri).map_err(map_err)?;
                    let filename = filename_hint.or_else(|| uri.rsplit('/').next().map(ToString::to_string));
                    return Ok((uri, filename, declared_mime));
                }

                // Local file path or file:// URI -> read and stage bytes to S3/MinIO.
                let local_path_str = uri.strip_prefix("file://").unwrap_or(&uri);
                let path = Path::new(local_path_str);
                let raw = tokio::fs::read(path).await.map_err(XbergError::Io)?;
                let filename = filename_hint
                    .or_else(|| path.file_name().and_then(|n| n.to_str()).map(ToString::to_string));
                let (obj_ref, _) = self
                    .store()
                    .stage_input_bytes(Bytes::from(raw))
                    .await
                    .map_err(map_err)?;
                Ok((obj_ref.to_s3_uri(), filename, declared_mime))
            }
        }
    }
}

fn is_http_uri(input: &ExtractInput) -> Option<&str> {
    if input.kind == ExtractInputKind::Uri
        && let Some(ref uri) = input.uri
        && (uri.starts_with("http://") || uri.starts_with("https://"))
    {
        return Some(uri.as_str());
    }
    None
}

#[async_trait]
impl PipelineExecutor for XbergTemporalClient {
    async fn extract_single(&self, input: ExtractInput, config: &ExtractionConfig) -> Result<ExtractionResult> {
        let started = Instant::now();
        let eff_config = apply_input_overrides(config, &input, None);
        if let Some(url) = is_http_uri(&input) {
            let (_wf_id, mut result) = self.extract_url(url.to_string(), eff_config).await.map_err(map_err)?;
            stamp_duration_ms(
                &mut result.results,
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            );
            return Ok(result);
        }
        let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(input).await?;
        let (_wf_id, mut result) = self
            .extract_from_s3(s3_uri, filename, declared_mime, eff_config, None)
            .await
            .map_err(map_err)?;
        stamp_duration_ms(
            &mut result.results,
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        );
        Ok(result)
    }

    async fn extract_with_layout_pages(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        pages: Vec<u32>,
    ) -> Result<ExtractionResult> {
        let started = Instant::now();
        let eff_config = apply_input_overrides(config, &input, None);
        let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(input).await?;
        let (_wf_id, mut result) = self
            .extract_from_s3(s3_uri, filename, declared_mime, eff_config, Some(pages))
            .await
            .map_err(map_err)?;
        stamp_duration_ms(
            &mut result.results,
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        );
        Ok(result)
    }

    async fn extract_batch(
        &self,
        inputs: Vec<ExtractInputWithOptions>,
        config: &ExtractionConfig,
    ) -> Result<ExtractionResult> {
        if inputs.is_empty() {
            return Ok(ExtractionResult::default());
        }

        // Single-input fast path avoids parent batch workflow overhead.
        if inputs.len() == 1 {
            let started = Instant::now();
            let single = inputs.into_iter().next().unwrap();
            let eff_config = apply_input_overrides(config, &single.input, single.use_layout_for_markdown);
            if let Some(url) = is_http_uri(&single.input) {
                let (_wf_id, mut result) = self.extract_url(url.to_string(), eff_config).await.map_err(map_err)?;
                let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                stamp_batch_item_metadata(&mut result.results, 0, elapsed_ms);
                return Ok(result);
            }
            let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(single.input).await?;
            let (_wf_id, mut result) = self
                .extract_from_s3(s3_uri, filename, declared_mime, eff_config, None)
                .await
                .map_err(map_err)?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            stamp_batch_item_metadata(&mut result.results, 0, elapsed_ms);
            return Ok(result);
        }

        // Partition HTTP(S) URLs (handled by UrlIngestionWorkflow) and file/S3/bytes inputs
        // (handled by BatchExtractionWorkflow), then merge in original order.
        let total_inputs = inputs.len();
        let mut doc_items = Vec::new();
        let mut doc_indices = Vec::new();
        let mut url_items = Vec::new();
        for (idx, item) in inputs.into_iter().enumerate() {
            let eff_config = apply_input_overrides(config, &item.input, item.use_layout_for_markdown);
            if let Some(url) = is_http_uri(&item.input) {
                url_items.push((idx, url.to_string(), eff_config));
            } else {
                let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(item.input).await?;
                doc_indices.push(idx);
                doc_items.push(BatchDocumentItem {
                    input_s3_uri: s3_uri,
                    declared_mime,
                    filename,
                    config_override: Some(eff_config),
                    layout_pages: None,
                });
            }
        }

        let mut results = Vec::new();
        let mut errors = Vec::new();
        let mut remote_urls = 0usize;
        let mut pages_crawled = 0usize;
        let mut documents_downloaded = 0usize;
        let mut crawl_final_urls = Vec::new();
        let mut crawl_redirect_count = 0usize;
        let mut crawl_unique_normalized_urls = Vec::new();

        if !doc_items.is_empty() {
            let batch_started = Instant::now();
            let wf_id = self
                .start_batch(doc_items, config.clone(), 16)
                .await
                .map_err(map_err)?;
            let batch_out = self.await_batch_output(&wf_id).await.map_err(map_err)?;
            let batch_elapsed_ms = u64::try_from(batch_started.elapsed().as_millis()).unwrap_or(u64::MAX);
            for outcome in batch_out.items {
                let orig_idx = doc_indices.get(outcome.index).copied().unwrap_or(outcome.index);
                if let Some(out) = outcome.output {
                    match self.load_result_from_s3(&out.result_s3_uri).await {
                        Ok(mut doc_res) => {
                            stamp_batch_item_metadata(&mut doc_res.results, orig_idx, batch_elapsed_ms);
                            results.append(&mut doc_res.results);
                            errors.append(&mut doc_res.errors);
                        }
                        Err(e) => {
                            errors.push(ExtractionErrorItem {
                                index: orig_idx,
                                code: 1017,
                                error_type: "storage_error".to_string(),
                                source: out.result_s3_uri,
                                message: e.to_string(),
                            });
                        }
                    }
                } else {
                    errors.push(ExtractionErrorItem {
                        index: orig_idx,
                        code: 1017,
                        error_type: "workflow_error".to_string(),
                        source: outcome.workflow_id,
                        message: outcome
                            .error
                            .unwrap_or_else(|| "child extraction workflow failed".to_string()),
                    });
                }
            }
        }

        for (orig_idx, url, eff_config) in url_items {
            remote_urls += 1;
            let url_started = Instant::now();
            match self.extract_url(url.clone(), eff_config).await {
                Ok((_, mut url_res)) => {
                    let url_elapsed_ms = u64::try_from(url_started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    stamp_batch_item_metadata(&mut url_res.results, orig_idx, url_elapsed_ms);
                    pages_crawled += url_res.summary.pages_crawled;
                    documents_downloaded += url_res.summary.documents_downloaded;
                    crawl_redirect_count += url_res.crawl_redirect_count;
                    crawl_final_urls.extend(url_res.crawl_final_urls);
                    crawl_unique_normalized_urls.extend(url_res.crawl_unique_normalized_urls);
                    results.append(&mut url_res.results);
                    errors.append(&mut url_res.errors);
                }
                Err(e) => {
                    errors.push(ExtractionErrorItem {
                        index: orig_idx,
                        code: 1017,
                        error_type: "url_workflow_error".to_string(),
                        source: url,
                        message: e.to_string(),
                    });
                }
            }
        }

        let results_count = results.len();
        let errors_count = errors.len();
        Ok(ExtractionResult {
            results,
            errors,
            summary: ExtractionSummary {
                inputs: total_inputs,
                results: results_count,
                errors: errors_count,
                remote_urls,
                pages_crawled,
                documents_downloaded,
            },
            crawl_final_urls,
            crawl_redirect_count,
            crawl_unique_normalized_urls,
        })
    }

    async fn submit_async(
        &self,
        inputs: Vec<ExtractInputWithOptions>,
        config: &ExtractionConfig,
    ) -> Result<String> {
        if inputs.is_empty() {
            return Err(XbergError::validation("No inputs provided".to_string()));
        }

        if inputs.len() == 1 {
            let single = inputs.into_iter().next().unwrap();
            let eff_config = apply_input_overrides(config, &single.input, single.use_layout_for_markdown);
            if let Some(url) = is_http_uri(&single.input) {
                return self
                    .start_url_extraction(url.to_string(), eff_config, 16)
                    .await
                    .map_err(map_err);
            }
            let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(single.input).await?;
            return self
                .start_extraction_from_s3(s3_uri, filename, declared_mime, eff_config, None)
                .await
                .map_err(map_err);
        }

        let mut items = Vec::with_capacity(inputs.len());
        for item in inputs {
            let eff_config = apply_input_overrides(config, &item.input, item.use_layout_for_markdown);
            let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(item.input).await?;
            items.push(BatchDocumentItem {
                input_s3_uri: s3_uri,
                declared_mime,
                filename,
                config_override: Some(eff_config),
                layout_pages: None,
            });
        }

        self.start_batch(items, config.clone(), 16).await.map_err(map_err)
    }

    async fn get_job_status(&self, job_id: &str, include_result: bool) -> Result<Option<ExternalJobStatus>> {
        match self.get_job_status(job_id, include_result).await {
            Ok(status) => {
                let ts = now_epoch_secs();
                Ok(Some(ExternalJobStatus {
                    job_id: status.job_id,
                    state: status.state,
                    stage: status.stage.map(|s| format!("{s:?}").to_lowercase()),
                    created_at: ts.clone(),
                    updated_at: ts,
                    result: status.result,
                    error: status.error,
                }))
            }
            Err(TemporalPipelineError::Temporal(msg)) if msg.to_lowercase().contains("not found") => Ok(None),
            Err(err) => Err(map_err(err)),
        }
    }

    async fn cancel_job(&self, job_id: &str) -> Result<ExternalCancelOutcome> {
        let Some(current) = <Self as PipelineExecutor>::get_job_status(self, job_id, false).await? else {
            return Ok(ExternalCancelOutcome::NotFound);
        };
        if matches!(current.state.as_str(), "completed" | "failed" | "cancelled") {
            return Ok(ExternalCancelOutcome::Conflict(current));
        }
        self.cancel_job(job_id).await.map_err(map_err)?;
        let mut updated = current;
        updated.state = "cancelled".to_string();
        updated.updated_at = now_epoch_secs();
        Ok(ExternalCancelOutcome::Cancelled(updated))
    }

    async fn cache_stats(&self) -> Result<(usize, f64)> {
        self.cache_stats().await.map_err(map_err)
    }

    async fn cache_clear(&self) -> Result<(usize, f64)> {
        self.clear_cache().await.map_err(map_err)
    }

    async fn chunk_text(&self, text: String, config_json: serde_json::Value) -> Result<Vec<String>> {
        self.chunk_text(text, config_json).await.map_err(map_err)
    }

    async fn embed_texts(&self, texts: Vec<String>, config_json: serde_json::Value) -> Result<Vec<Vec<f32>>> {
        self.embed_texts(texts, config_json).await.map_err(map_err)
    }
}

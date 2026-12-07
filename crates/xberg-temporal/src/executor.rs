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
    ExtractInput, ExtractInputKind, ExtractInputWithOptions, ExtractionConfig, ExtractionResult,
};
use xberg::engine::seams::{AsyncExtractionOptions, ExternalCancelOutcome, ExternalJobStatus, PipelineExecutor};
use xberg::{Result, XbergError};

use crate::client::XbergTemporalClient;
use crate::error::TemporalPipelineError;
use crate::types::{BatchDocumentItem, ExtractionWorkflowInput, is_http_url};
#[cfg(any(feature = "redaction", feature = "layout-detection"))]
use crate::{
    types::{SpecializedExtraction, SpecializedWorkflowInput},
    workflows::SpecializedExtractionWorkflow,
};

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
    #[cfg(any(feature = "redaction", feature = "layout-detection"))]
    async fn extract_specialized<T: serde::de::DeserializeOwned>(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        extraction: SpecializedExtraction,
    ) -> Result<T> {
        if input.kind != ExtractInputKind::Bytes {
            return Err(XbergError::validation("specialized extraction requires a bytes input"));
        }
        let config = apply_input_overrides(config, &input, None);
        let cancellation = config.cancel_token.clone();
        let (input_s3_uri, filename, declared_mime) = self.resolve_input_to_s3(input, &config).await?;
        let id = format!("xberg-specialized-{}", uuid::Uuid::new_v4());
        let options = self.workflow_start_options(
            &id,
            AsyncExtractionOptions {
                timeout_secs: config.extraction_timeout_secs,
                include_image_data: true,
            },
        );
        let input = SpecializedWorkflowInput {
            document: ExtractionWorkflowInput {
                input_s3_uri,
                declared_mime,
                filename,
                config,
                layout_pages: None,
                archive_plan_s3_key: None,
                queues: self.queues().clone(),
            },
            extraction,
        };
        let handle = self
            .temporal_client()
            .start_workflow(SpecializedExtractionWorkflow::run, input, options)
            .await
            .map_err(|error| XbergError::Other(format!("start specialized workflow '{id}': {error}")))?;
        let uri = self
            .await_with_cancellation(&id, cancellation.as_ref(), async {
                handle
                    .get_result(temporalio_client::WorkflowGetResultOptions::default())
                    .await
                    .map_err(|error| {
                        TemporalPipelineError::Temporal(format!("specialized workflow '{id}' failed: {error}"))
                    })
            })
            .await
            .map_err(map_err)?;
        let key = self.store().resolve_key(&uri).map_err(map_err)?;
        let result = self.store().get_bytes(&key).await.map_err(map_err)?;
        serde_json::from_slice(&result).map_err(XbergError::from)
    }

    /// Resolve any [`ExtractInput`] (raw bytes, local file path, `file://` URI, or `s3://` URI)
    /// into a staged S3 URI, optional filename, and optional declared MIME type.
    async fn resolve_input_to_s3(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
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
                let uri = input
                    .uri
                    .ok_or_else(|| XbergError::validation("ExtractInput with kind=uri is missing `uri`".to_string()))?;

                if uri.starts_with("s3://") {
                    let _ = self.store().resolve_key(&uri).map_err(map_err)?;
                    let filename = filename_hint.or_else(|| uri.rsplit('/').next().map(ToString::to_string));
                    return Ok((uri, filename, declared_mime));
                }

                if !config.url.allow_local_file_inputs {
                    return Err(XbergError::validation(
                        "local filesystem path inputs are disabled by configuration",
                    ));
                }
                let path = if uri.starts_with("file://") {
                    if !config.url.allow_file_uris {
                        return Err(XbergError::validation(
                            "file:// URI inputs are disabled by configuration",
                        ));
                    }
                    url::Url::parse(&uri)
                        .ok()
                        .and_then(|url| url.to_file_path().ok())
                        .ok_or_else(|| XbergError::validation("invalid or non-local file URI"))?
                } else {
                    if uri.contains("://") {
                        return Err(XbergError::validation("unsupported input URI scheme"));
                    }
                    Path::new(&uri).to_owned()
                };
                let raw = tokio::fs::read(&path).await.map_err(XbergError::Io)?;
                let filename =
                    filename_hint.or_else(|| path.file_name().and_then(|n| n.to_str()).map(ToString::to_string));
                let (obj_ref, _) = self
                    .store()
                    .stage_input_bytes(Bytes::from(raw))
                    .await
                    .map_err(map_err)?;
                Ok((obj_ref.to_s3_uri(), filename, declared_mime))
            }
        }
    }
    async fn stage_batch_items(
        &self,
        inputs: Vec<ExtractInputWithOptions>,
        config: &ExtractionConfig,
    ) -> Vec<BatchDocumentItem> {
        let mut items = Vec::with_capacity(inputs.len());
        for item in inputs {
            let effective = apply_input_overrides(config, &item.input, item.use_layout_for_markdown);
            let resolved = if let Some(url) = is_http_uri(&item.input) {
                Ok((url.to_owned(), item.input.filename, item.input.mime_type))
            } else {
                self.resolve_input_to_s3(item.input, &effective).await
            };
            let (uri, filename, declared_mime, preparation_error) = match resolved {
                Ok((uri, filename, declared_mime)) => (uri, filename, declared_mime, None),
                Err(error) => (String::new(), None, None, Some(error.to_string())),
            };
            items.push(BatchDocumentItem {
                input_s3_uri: uri,
                filename,
                declared_mime,
                config_override: Some(effective),
                layout_pages: None,
                preparation_error,
            });
        }
        items
    }
}

fn is_http_uri(input: &ExtractInput) -> Option<&str> {
    if input.kind == ExtractInputKind::Uri
        && let Some(ref uri) = input.uri
        && is_http_url(uri)
    {
        return Some(uri.as_str());
    }
    None
}

#[async_trait]
impl PipelineExecutor for XbergTemporalClient {
    #[cfg(feature = "redaction")]
    async fn extract_with_external_redaction(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        findings: Vec<xberg::core::config::ExternalRedactionFinding>,
        offset_encoding: xberg::core::config::RedactionOffsetEncoding,
        max_findings: Option<u32>,
    ) -> Result<ExtractionResult> {
        self.extract_specialized(
            input,
            config,
            SpecializedExtraction::ExternalRedaction {
                findings,
                offset_encoding,
                max_findings,
            },
        )
        .await
    }

    #[cfg(feature = "layout-detection")]
    async fn extract_with_layout_region_text(
        &self,
        input: ExtractInput,
        config: &ExtractionConfig,
        pages: Vec<u32>,
    ) -> Result<xberg::engine::LayoutRegionTextExtraction> {
        self.extract_specialized(input, config, SpecializedExtraction::LayoutRegionText { pages })
            .await
    }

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
        let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(input, &eff_config).await?;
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
        let (s3_uri, filename, declared_mime) = self.resolve_input_to_s3(input, &eff_config).await?;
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
        let started = Instant::now();
        if inputs.len() == 1 {
            let single = inputs.into_iter().next().expect("one batch input");
            let effective = apply_input_overrides(config, &single.input, single.use_layout_for_markdown);
            let mut input = single.input;
            input.config = None;
            let mut result = self.extract_single(input, &effective).await?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            stamp_batch_item_metadata(&mut result.results, 0, elapsed_ms);
            return Ok(result);
        }

        let items = self.stage_batch_items(inputs, config).await;
        let id = self
            .start_batch(items, config.clone(), config.max_concurrent_extractions.unwrap_or(16))
            .await
            .map_err(map_err)?;
        let output = self
            .await_with_cancellation(&id, config.cancel_token.as_ref(), self.await_batch_output(&id))
            .await
            .map_err(map_err)?;
        let mut result = self.load_batch_result(output).await.map_err(map_err)?;
        stamp_duration_ms(
            &mut result.results,
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        );
        Ok(result)
    }

    async fn submit_async(&self, inputs: Vec<ExtractInputWithOptions>, config: &ExtractionConfig) -> Result<String> {
        self.submit_async_with_options(
            inputs,
            config,
            AsyncExtractionOptions {
                timeout_secs: config.extraction_timeout_secs,
                include_image_data: true,
            },
        )
        .await
    }

    async fn submit_async_with_options(
        &self,
        inputs: Vec<ExtractInputWithOptions>,
        config: &ExtractionConfig,
        options: AsyncExtractionOptions,
    ) -> Result<String> {
        if inputs.is_empty() {
            return Err(XbergError::validation("No inputs provided"));
        }
        let concurrency = config.max_concurrent_extractions.unwrap_or(16);
        if inputs.len() == 1 {
            let single = inputs.into_iter().next().expect("one job input");
            let effective = apply_input_overrides(config, &single.input, single.use_layout_for_markdown);
            let options = AsyncExtractionOptions {
                timeout_secs: options
                    .timeout_secs
                    .into_iter()
                    .chain(effective.extraction_timeout_secs)
                    .min(),
                ..options
            };
            if let Some(url) = is_http_uri(&single.input) {
                return self
                    .start_url_with_options(url.to_owned(), effective, concurrency, options)
                    .await
                    .map_err(map_err);
            }
            let (input_s3_uri, filename, declared_mime) = self.resolve_input_to_s3(single.input, &effective).await?;
            let input = ExtractionWorkflowInput {
                input_s3_uri,
                filename,
                declared_mime,
                config: effective,
                layout_pages: None,
                archive_plan_s3_key: None,
                queues: self.queues().clone(),
            };
            return self.start_document(input, options).await.map_err(map_err);
        }
        let items = self.stage_batch_items(inputs, config).await;
        self.start_batch_with_options(items, config.clone(), concurrency, options)
            .await
            .map_err(map_err)
    }

    async fn get_job_status(&self, job_id: &str, include_result: bool) -> Result<Option<ExternalJobStatus>> {
        match self.get_job_status(job_id, include_result).await {
            Ok(status) => Ok(Some(ExternalJobStatus {
                job_id: status.job_id,
                state: status.state,
                stage: status.stage.map(|s| format!("{s:?}").to_lowercase()),
                created_at: status.created_at,
                updated_at: status.updated_at,
                include_image_data: status.include_image_data,
                result: status.result,
                error: status.error,
            })),
            Err(TemporalPipelineError::JobNotFound(_)) => Ok(None),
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
        updated.updated_at = jiff::Timestamp::now().to_string();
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

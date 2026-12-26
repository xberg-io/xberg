//! Per-chunk multi-label LLM classification driver.
//!
//! Iterates `ExtractedDocument::chunks`, groups them into bounded-size batches to
//! amortize the fixed cost of a (potentially large) label-definition prompt block,
//! and runs those batches with bounded concurrency against the configured LLM
//! using `llm::structured::complete_json`.
//!
//! Unlike [`super::page_classifier`], every chunk always receives zero, one, or
//! many labels — there is no single-label mode.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::core::config::{ChunkClassificationConfig, ChunkClassificationDefinition};
use crate::llm::structured::{JsonRequest, complete_json};
use crate::types::classification::ClassificationLabel;
use crate::types::{ExtractedDocument, LlmUsage, ProcessingWarning};
use crate::utils::fence;

/// Stable, lowercase warning source for partial chunk-classification batch
/// failures (#264). See `core::diagnostics` for the convention.
const PARTIAL_FAILURE_WARNING_SOURCE: &str = "chunk_classification";

/// Default Jinja2 template used when `ChunkClassificationConfig::prompt_template`
/// is `None`. It renders to the system message and the numbered chunks, each delimited, are the
/// user message. A custom template is sent as one user message; its variables are `definitions` (rendered label +
/// description list) and `chunks` (numbered chunk texts in the current batch). A custom template has to
/// use `chunks`.
pub const DEFAULT_CHUNK_CLASSIFICATION_TEMPLATE: &str = "\
You are a precise document classification system operating on chunks of a larger \
document. Each chunk may match zero, one, or multiple of the following label \
definitions:

{{ definitions }}

For every numbered chunk in the user message, return every label that applies. Order is not \
significant. If no label fits a chunk, return an empty list for it. Do not invent \
labels not in the list above.

Respond as JSON that matches the provided schema, with one entry per chunk index.";

pub(crate) fn require_chunks_placeholder(template: &str) -> crate::Result<()> {
    crate::llm::prompts::require_document_variable(template, "chunk_classification.prompt_template", "chunks")
}

/// Render the definitions block: one `- label: description` line per entry.
fn render_definitions(definitions: &[ChunkClassificationDefinition]) -> String {
    definitions
        .iter()
        .map(|d| format!("- {}: {}", d.label, d.description))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Render the numbered chunk-text block for a single batch. `delimit` puts each chunk between its
/// own markers, with the index outside them.
fn render_chunks_block(batch: &[(usize, String)], delimit: bool) -> String {
    batch
        .iter()
        .map(|(index, text)| {
            if delimit {
                format!("[{index}]\n{}", fence::fenced("CHUNK", text))
            } else {
                format!("[{index}]\n{text}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Build the JSON schema constraining the LLM's batch response.
///
/// Shape: `{"results": [{"index": int, "labels": [{"label": str, "confidence": float?}]}]}`.
fn build_schema(definitions: &[ChunkClassificationDefinition]) -> Value {
    let label_enum: Vec<Value> = definitions.iter().map(|d| Value::String(d.label.clone())).collect();
    let label_object = json!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "enum": label_enum },
            "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
        },
        "required": ["label"],
        "additionalProperties": false,
    });

    json!({
        "type": "object",
        "properties": {
            "results": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "index": { "type": "integer" },
                        "labels": { "type": "array", "items": label_object },
                    },
                    "required": ["index", "labels"],
                    "additionalProperties": false,
                },
            },
        },
        "required": ["results"],
        "additionalProperties": false,
    })
}

/// Parse the LLM's batch JSON response into a `chunk_index -> labels` map.
///
/// Entries whose `index` does not correspond to a chunk in the batch are kept as
/// keyed by whatever index the model reported; the caller only applies entries
/// that match a real chunk index, so a hallucinated index is silently dropped.
fn parse_batch_response(value: &Value) -> HashMap<usize, Vec<ClassificationLabel>> {
    let mut out = HashMap::new();
    let Some(results) = value.get("results").and_then(|v| v.as_array()) else {
        return out;
    };
    for entry in results {
        let Some(index) = entry.get("index").and_then(|v| v.as_u64()) else {
            continue;
        };
        let mut labels = Vec::new();
        if let Some(arr) = entry.get("labels").and_then(|v| v.as_array()) {
            for label_entry in arr {
                if let Some(label) = label_entry.get("label").and_then(|v| v.as_str()) {
                    labels.push(ClassificationLabel {
                        label: label.to_string(),
                        confidence: label_entry.get("confidence").and_then(|v| v.as_f64()).map(|f| f as f32),
                    });
                }
            }
        }
        out.insert(index as usize, labels);
    }
    out
}

/// Pre-rendered classification context shared across every batch.
struct ClassifyChunkContext {
    template: String,
    /// No custom template is configured.
    default_template: bool,
    definitions_rendered: String,
    schema: Value,
}

impl ClassifyChunkContext {
    fn new(config: &ChunkClassificationConfig) -> Self {
        let template = config
            .prompt_template
            .clone()
            .unwrap_or_else(|| DEFAULT_CHUNK_CLASSIFICATION_TEMPLATE.to_string());
        Self {
            template,
            default_template: config.prompt_template.is_none(),
            definitions_rendered: render_definitions(&config.definitions),
            schema: build_schema(&config.definitions),
        }
    }
}

/// Classify a single batch of `(chunk_index, chunk_text)` pairs.
///
/// Returns the parsed `chunk_index -> labels` map (only for chunks the model
/// actually reported) plus the LLM call's usage record, if any.
async fn classify_batch(
    batch: &[(usize, String)],
    ctx: &ClassifyChunkContext,
    llm_config: &crate::core::config::LlmConfig,
) -> crate::Result<(HashMap<usize, Vec<ClassificationLabel>>, Option<LlmUsage>)> {
    let chunks_rendered = render_chunks_block(batch, ctx.default_template);
    let render_ctx = minijinja::context! {
        definitions => &ctx.definitions_rendered,
        chunks => &chunks_rendered,
    };
    let rendered = crate::llm::prompts::render_template(&ctx.template, &render_ctx)?;
    let (system, user) = if ctx.default_template {
        (Some(fence::instructions(&rendered)), chunks_rendered)
    } else {
        (None, rendered)
    };

    let request = JsonRequest {
        system: system.as_deref(),
        prompt: &user,
        schema_name: "chunk_classification_multi",
        description: None,
        schema: &ctx.schema,
        reply_schema: None,
        strict: false,
        source: "chunk_classification",
    };
    let (value, usage) = complete_json(llm_config, request).await?;

    Ok((parse_batch_response(&value), usage))
}

/// What a single spawned classification batch resolves to.
type BatchTaskResult = crate::Result<(HashMap<usize, Vec<ClassificationLabel>>, Option<LlmUsage>)>;

/// Aggregated result of draining every spawned classification batch.
struct BatchOutcome {
    per_chunk: HashMap<usize, Vec<ClassificationLabel>>,
    usages: Vec<LlmUsage>,
    first_error: Option<crate::XbergError>,
    failed_batches: usize,
    any_success: bool,
}

/// Group non-empty texts into `batch_size`-sized batches of `(index, text)`.
///
/// The index is the text's position in the input, not in the filtered
/// list, so results can be written back onto the right chunk. ~keep
fn build_batches(texts: &[&str], batch_size: usize) -> Vec<Vec<(usize, String)>> {
    texts
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.is_empty())
        .map(|(index, text)| (index, (*text).to_owned()))
        .collect::<Vec<_>>()
        .chunks(batch_size)
        .map(<[(usize, String)]>::to_vec)
        .collect()
}

/// Drain every spawned batch task, keeping partial results and the first error.
///
/// A panicked or cancelled join is folded into the same error channel as a failed
/// batch so one broken task cannot abort the surviving batches' results. ~keep
async fn collect_batch_outcomes(join_set: &mut tokio::task::JoinSet<BatchTaskResult>) -> BatchOutcome {
    let mut per_chunk: HashMap<usize, Vec<ClassificationLabel>> = HashMap::new();
    let mut usages: Vec<LlmUsage> = Vec::new();
    let mut first_error: Option<crate::XbergError> = None;
    let mut failed_batches = 0usize;
    let mut any_success = false;

    while let Some(joined) = join_set.join_next().await {
        let batch_result = match joined {
            Ok(inner) => inner,
            Err(join_err) => Err(crate::core::runtime::join_error(join_err)),
        };
        match batch_result {
            Ok((labels_by_index, usage)) => {
                any_success = true;
                per_chunk.extend(labels_by_index);
                if let Some(u) = usage {
                    usages.push(u);
                }
            }
            Err(err) => {
                usages.extend(crate::llm::usage::usage_from_error(&err));
                failed_batches += 1;
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }

    BatchOutcome {
        per_chunk,
        usages,
        first_error,
        failed_batches,
        any_success,
    }
}

/// The labels of a list of texts classified with [`classify_chunk_texts`].
#[derive(Debug, Clone, Default)]
#[cfg_attr(alef, alef(skip))]
pub struct ChunkTextClassifications {
    /// One entry per input text, in input order. Empty for an empty text, a text the model
    /// matched no label to or left out of its reply, and a text of a failed batch.
    pub labels: Vec<Vec<ClassificationLabel>>,
    /// The usage of every billed LLM request.
    pub llm_usage: Vec<LlmUsage>,
    /// Set when some batches failed and others succeeded.
    pub warnings: Vec<ProcessingWarning>,
}

/// Classify texts that do not belong to an [`ExtractedDocument`], as [`classify_chunks`] does
/// its chunks.
///
/// # Errors
///
/// Returns [`crate::XbergError::Validation`] when `config.definitions` is empty or a custom
/// prompt template does not use `chunks`, and the first
/// batch error when every batch fails. An error carries no usage beyond that of its own reply
/// (see [`usage_from_error`](crate::llm::usage::usage_from_error)).
/// For a failed LLM call, `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected`
/// or `Timeout`, and `Decode` for a reply that cannot be used.
#[cfg_attr(alef, alef(skip))]
pub async fn classify_chunk_texts(
    texts: &[&str],
    config: &ChunkClassificationConfig,
) -> crate::Result<ChunkTextClassifications> {
    let mut llm_usage = Vec::new();
    let mut warnings = Vec::new();
    let mut per_text = classify_texts(texts, config, &mut llm_usage, &mut warnings).await?;
    let labels = (0..texts.len())
        .map(|index| per_text.remove(&index).unwrap_or_default())
        .collect();
    Ok(ChunkTextClassifications {
        labels,
        llm_usage,
        warnings,
    })
}

/// Classify `texts` in batches, keyed by position. Usage is added to `usages` even when the call
/// fails, and a partial failure is reported in `warnings`.
async fn classify_texts(
    texts: &[&str],
    config: &ChunkClassificationConfig,
    usages: &mut Vec<LlmUsage>,
    warnings: &mut Vec<ProcessingWarning>,
) -> crate::Result<HashMap<usize, Vec<ClassificationLabel>>> {
    if config.definitions.is_empty() {
        return Err(crate::XbergError::validation(
            "ChunkClassificationConfig.definitions must contain at least one entry",
        ));
    }
    if let Some(template) = config.prompt_template.as_deref() {
        require_chunks_placeholder(template)?;
    }

    let batch_size = config.batch_size.max(1);
    let max_concurrency = config.max_concurrency.max(1);

    let batches = build_batches(texts, batch_size);

    if batches.is_empty() {
        return Ok(HashMap::new());
    }
    let total_batches = batches.len();

    let ctx = Arc::new(ClassifyChunkContext::new(config));
    let llm_config = Arc::new(config.llm.clone());
    let semaphore = Arc::new(tokio::sync::Semaphore::new(max_concurrency));

    let mut join_set = tokio::task::JoinSet::new();
    for batch in batches {
        let ctx = Arc::clone(&ctx);
        let llm_config = Arc::clone(&llm_config);
        let semaphore = Arc::clone(&semaphore);
        join_set.spawn(crate::llm::transport::inherit(async move {
            let _permit = semaphore.acquire_owned().await.map_err(|error| {
                crate::XbergError::async_runtime_with_source(
                    "chunk-classification concurrency semaphore closed unexpectedly",
                    error,
                )
            })?;
            classify_batch(&batch, &ctx, &llm_config).await
        }));
    }

    let BatchOutcome {
        per_chunk,
        usages: billed,
        first_error,
        failed_batches,
        any_success,
    } = collect_batch_outcomes(&mut join_set).await;

    usages.extend(billed);

    if !any_success && let Some(err) = first_error {
        return Err(err);
    }

    if let Some(err) = &first_error {
        crate::core::extractor::cacheability::block_publication_after_stage_failure(err);
        let message = partial_batch_failure_message(failed_batches, total_batches, err);
        crate::core::diagnostics::push_warning(warnings, PARTIAL_FAILURE_WARNING_SOURCE, message);
    }

    Ok(per_chunk)
}

/// Run chunk classification against an extraction result.
///
/// Mutates `ChunkMetadata::classifications` on every chunk in
/// `result.chunks` and appends every LLM call's usage to `result.llm_usage`.
/// A chunk whose classification batch call fails (or that the model omitted
/// from its response) is simply left with an empty `classifications` vector for
/// that chunk, unless the failure is a validation error (empty config) or every
/// batch task fails, in which case the first error is returned.
///
/// # Errors
///
/// Returns [`crate::XbergError::Validation`] when `config.definitions` is empty or a custom
/// prompt template does not use `chunks`.
/// Returns the first batch error encountered when rendering the prompt or
/// calling the LLM fails for every batch; partial failures on a subset of
/// batches are recorded here as a `ProcessingWarning` on `result` instead of
/// aborting the whole run.
///
/// For a failed LLM call, `failure_kind()` on the error is `Transport`, `RateLimited`, `Rejected`
/// or `Timeout`, and `Decode` for a reply that cannot be used.
#[cfg_attr(alef, alef(skip))]
pub async fn classify_chunks(result: &mut ExtractedDocument, config: &ChunkClassificationConfig) -> crate::Result<()> {
    let texts: Vec<&str> = result
        .chunks
        .iter()
        .flatten()
        .map(|chunk| chunk.content.as_str())
        .collect();
    let mut usages = Vec::new();
    let outcome = classify_texts(&texts, config, &mut usages, &mut result.processing_warnings).await;

    if !usages.is_empty() {
        result.llm_usage.get_or_insert_with(Vec::new).extend(usages);
    }
    let per_chunk = outcome?;

    if let Some(chunks_mut) = result.chunks.as_mut() {
        apply_batch_results(chunks_mut, per_chunk);
    }

    Ok(())
}

/// Classify a document's chunks and return the updated document.
///
/// This owned form preserves the mutations when the document crosses a language-binding boundary.
/// Rust callers that already own a mutable document can use [`classify_chunks`] to avoid moving it.
///
/// # Errors
///
/// Returns the same validation and LLM errors as [`classify_chunks`].
pub async fn classify_chunks_owned(
    mut result: ExtractedDocument,
    config: &ChunkClassificationConfig,
) -> crate::Result<ExtractedDocument> {
    classify_chunks(&mut result, config).await?;
    Ok(result)
}

/// Build the warning message for a chunk-classification run where some
/// batches failed but at least one succeeded. The chunks belonging to the
/// failed batches are left with an empty `classifications` vector, which is
/// otherwise indistinguishable from "classified, no label matched" (#264).
fn partial_batch_failure_message(
    failed_batches: usize,
    total_batches: usize,
    last_error: &crate::XbergError,
) -> String {
    format!(
        "{failed_batches} of {total_batches} chunk-classification batch{} failed; \
         chunks in the failed batch{} were left without classifications (last error: {last_error})",
        if total_batches == 1 { "" } else { "es" },
        if failed_batches == 1 { "" } else { "es" },
    )
}

/// Write each batch's parsed labels onto the matching chunk's
/// `ChunkMetadata::classifications`. Chunks with no entry in `per_chunk`
/// (skipped as empty, or dropped by a failed batch) are left untouched, so
/// their `classifications` stays whatever it already was (empty, by
/// construction, before this stage runs).
fn apply_batch_results(chunks: &mut [crate::types::Chunk], mut per_chunk: HashMap<usize, Vec<ClassificationLabel>>) {
    for (index, chunk) in chunks.iter_mut().enumerate() {
        if let Some(labels) = per_chunk.remove(&index) {
            chunk.metadata.classifications = labels;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definitions() -> Vec<ChunkClassificationDefinition> {
        vec![
            ChunkClassificationDefinition {
                label: "director_appointment".to_string(),
                description: "A person is appointed, elected, or designated as a director.".to_string(),
            },
            ChunkClassificationDefinition {
                label: "director_resignation".to_string(),
                description: "A director resigned, retired, or was removed.".to_string(),
            },
            ChunkClassificationDefinition {
                label: "registered_office_change".to_string(),
                description: "The registered office or legal address of an entity changes.".to_string(),
            },
        ]
    }

    #[test]
    fn build_schema_uses_labels_array_with_enum() {
        let schema = build_schema(&definitions());
        assert_eq!(schema["properties"]["results"]["type"], "array");
        let label_enum =
            &schema["properties"]["results"]["items"]["properties"]["labels"]["items"]["properties"]["label"]["enum"];
        assert_eq!(label_enum.as_array().unwrap().len(), 3);
    }

    #[test]
    fn render_definitions_joins_label_and_description() {
        let rendered = render_definitions(&definitions());
        assert_eq!(
            rendered,
            "- director_appointment: A person is appointed, elected, or designated as a director.\n\
             - director_resignation: A director resigned, retired, or was removed.\n\
             - registered_office_change: The registered office or legal address of an entity changes."
        );
    }

    #[test]
    fn render_chunks_block_numbers_each_chunk() {
        let batch = vec![(0usize, "alpha text".to_string()), (3usize, "beta text".to_string())];
        let rendered = render_chunks_block(&batch, false);
        assert_eq!(rendered, "[0]\nalpha text\n\n[3]\nbeta text");
    }

    #[test]
    fn render_chunks_block_delimits_each_chunk_on_its_own() {
        let batch = vec![(0usize, "alpha text".to_string()), (3usize, "beta text".to_string())];

        let rendered = render_chunks_block(&batch, true);

        let (first, second) = rendered.split_once("\n\n[3]\n").expect("two numbered chunks");
        assert!(first.starts_with("[0]\n--- BEGIN CHUNK_"), "{rendered}");
        assert_eq!(fence::delimited(first, "CHUNK").1, "alpha text");
        assert_eq!(fence::delimited(second, "CHUNK").1, "beta text");
        assert_ne!(fence::delimited(first, "CHUNK").0, fence::delimited(second, "CHUNK").0);
    }

    #[test]
    fn parse_batch_response_maps_multiple_chunks_to_their_labels() {
        let payload = json!({
            "results": [
                {
                    "index": 0,
                    "labels": [
                        {"label": "director_appointment", "confidence": 0.93},
                        {"label": "registered_office_change", "confidence": 0.81},
                    ]
                },
                {
                    "index": 1,
                    "labels": []
                },
            ]
        });
        let parsed = parse_batch_response(&payload);
        assert_eq!(parsed.len(), 2);
        let chunk0 = &parsed[&0];
        assert_eq!(chunk0.len(), 2);
        assert_eq!(chunk0[0].label, "director_appointment");
        assert_eq!(chunk0[0].confidence, Some(0.93));
        assert_eq!(chunk0[1].label, "registered_office_change");
        assert_eq!(chunk0[1].confidence, Some(0.81));
        assert!(parsed[&1].is_empty());
    }

    #[test]
    fn parse_batch_response_drops_entries_missing_an_index() {
        let payload = json!({
            "results": [
                {"labels": [{"label": "director_appointment"}]},
                {"index": 2, "labels": [{"label": "director_resignation"}]},
            ]
        });
        let parsed = parse_batch_response(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[&2][0].label, "director_resignation");
    }

    #[test]
    fn parse_batch_response_empty_results_yields_empty_map() {
        let parsed = parse_batch_response(&json!({"results": []}));
        assert!(parsed.is_empty());
    }

    fn empty_chunk(index: usize) -> crate::types::Chunk {
        crate::types::Chunk {
            content: format!("chunk {index}"),
            chunk_type: Default::default(),
            embedding: None,
            sparse_embedding: None,
            late_interaction: None,
            metadata: crate::types::ChunkMetadata {
                byte_start: 0,
                byte_end: 0,
                token_count: None,
                chunk_index: index,
                total_chunks: 3,
                first_page: None,
                last_page: None,
                heading_context: None,
                heading_path: Vec::new(),
                image_indices: Vec::new(),
                node_ids: Vec::new(),
                page_spans: Vec::new(),
                classifications: Vec::new(),
            },
        }
    }

    #[test]
    fn apply_batch_results_writes_multi_label_results_onto_matching_chunks() {
        let mut chunks = vec![empty_chunk(0), empty_chunk(1), empty_chunk(2)];
        let mut per_chunk = HashMap::new();
        per_chunk.insert(
            0,
            vec![
                ClassificationLabel {
                    label: "director_appointment".to_string(),
                    confidence: Some(0.93),
                },
                ClassificationLabel {
                    label: "registered_office_change".to_string(),
                    confidence: Some(0.81),
                },
            ],
        );
        per_chunk.insert(2, vec![]);

        apply_batch_results(&mut chunks, per_chunk);

        assert_eq!(chunks[0].metadata.classifications.len(), 2);
        assert_eq!(chunks[0].metadata.classifications[0].label, "director_appointment");
        assert_eq!(chunks[0].metadata.classifications[1].label, "registered_office_change");
        assert!(chunks[1].metadata.classifications.is_empty());
        assert!(chunks[2].metadata.classifications.is_empty());
    }

    #[test]
    fn partial_batch_failure_message_names_counts_and_last_error() {
        let err = crate::XbergError::Other("model timed out".to_string());
        let message = partial_batch_failure_message(1, 3, &err);
        assert_eq!(
            message,
            "1 of 3 chunk-classification batches failed; chunks in the failed batch \
             were left without classifications (last error: model timed out)"
        );
    }

    #[test]
    fn partial_batch_failure_message_pluralizes_singular_counts() {
        let err = crate::XbergError::Other("boom".to_string());
        let message = partial_batch_failure_message(1, 1, &err);
        assert_eq!(
            message,
            "1 of 1 chunk-classification batch failed; chunks in the failed batch \
             were left without classifications (last error: boom)"
        );
    }

    #[tokio::test]
    async fn a_batch_task_that_panics_is_reported_as_a_contained_panic() {
        let mut join_set = tokio::task::JoinSet::<BatchTaskResult>::new();
        join_set.spawn(async { panic!("batch task panic") });

        let outcome = collect_batch_outcomes(&mut join_set).await;

        assert_eq!(outcome.failed_batches, 1);
        let Some(crate::XbergError::Other(message)) = outcome.first_error else {
            panic!("expected a contained panic, got {:?}", outcome.first_error);
        };
        assert_eq!(
            message,
            format!(
                "{}blocking task: batch task panic",
                crate::XbergError::CONTAINED_PANIC_PREFIX
            )
        );
    }

    #[tokio::test]
    async fn classify_chunks_returns_validation_error_when_definitions_empty() {
        let config = ChunkClassificationConfig {
            prompt_template: None,
            definitions: Vec::new(),
            llm: crate::core::config::LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
            batch_size: 10,
            max_concurrency: 4,
        };
        let mut result = ExtractedDocument {
            content: "x".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            ..Default::default()
        };
        let err = classify_chunks(&mut result, &config).await.unwrap_err();
        assert!(err.to_string().contains("definitions must contain at least one entry"));
    }

    #[tokio::test]
    async fn classify_chunks_is_noop_when_no_chunks_present() {
        let config = ChunkClassificationConfig {
            prompt_template: None,
            definitions: definitions(),
            llm: crate::core::config::LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
            batch_size: 10,
            max_concurrency: 4,
        };
        let mut result = ExtractedDocument {
            content: "x".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            chunks: None,
            ..Default::default()
        };
        classify_chunks(&mut result, &config).await.unwrap();
        assert!(result.chunks.is_none());
    }

    #[tokio::test]
    async fn classify_chunks_owned_returns_the_updated_document() {
        let config = ChunkClassificationConfig {
            prompt_template: None,
            definitions: definitions(),
            llm: crate::core::config::LlmConfig {
                model: "openai/gpt-4o-mini".to_string(),
                ..Default::default()
            },
            batch_size: 10,
            max_concurrency: 4,
        };
        let result = ExtractedDocument {
            content: "x".to_string(),
            mime_type: std::borrow::Cow::Borrowed("text/plain"),
            chunks: None,
            ..Default::default()
        };

        let updated = classify_chunks_owned(result, &config).await.unwrap();

        assert_eq!(updated.content, "x");
        assert!(updated.chunks.is_none());
    }

    /// Two one-chunk batches, sent one at a time.
    fn two_batches(llm: crate::core::config::LlmConfig) -> (ExtractedDocument, ChunkClassificationConfig) {
        let document = ExtractedDocument {
            chunks: Some(vec![empty_chunk(0), empty_chunk(1)]),
            ..Default::default()
        };
        let config = ChunkClassificationConfig {
            prompt_template: None,
            definitions: definitions(),
            llm,
            batch_size: 1,
            max_concurrency: 1,
        };
        (document, config)
    }

    fn billed_totals(document: &ExtractedDocument) -> Vec<Option<u64>> {
        let usage = document.llm_usage.as_ref().expect("both batches were billed");
        usage.iter().map(|entry| entry.total_tokens).collect()
    }

    #[tokio::test]
    async fn truncated_batches_keep_their_usage_when_every_batch_fails() {
        use crate::llm::usage::test_support::{billed_reply, config_for};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(billed_reply(Some("{\"results\":[]}"), "length"))
            .expect(2)
            .mount(&server)
            .await;
        let (mut document, config) = two_batches(config_for(&server));

        classify_chunks(&mut document, &config)
            .await
            .expect_err("every batch was cut off");

        assert_eq!(billed_totals(&document), [Some(14), Some(14)]);
    }

    #[tokio::test]
    async fn a_truncated_batch_keeps_its_usage_when_another_succeeds() {
        use crate::llm::usage::test_support::{billed_reply, config_for};
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(billed_reply(Some("{\"results\":[]}"), "stop"))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(billed_reply(Some("{\"results\":[]}"), "length"))
            .expect(1)
            .mount(&server)
            .await;
        let (mut document, config) = two_batches(config_for(&server));

        classify_chunks(&mut document, &config)
            .await
            .expect("one batch succeeds");

        assert_eq!(billed_totals(&document), [Some(14), Some(14)]);
        assert_eq!(document.processing_warnings.len(), 1);
        assert_eq!(document.processing_warnings[0].source, "chunk_classification");
    }

    fn text_config(llm: crate::core::config::LlmConfig) -> ChunkClassificationConfig {
        ChunkClassificationConfig {
            prompt_template: None,
            definitions: definitions(),
            llm,
            batch_size: 10,
            max_concurrency: 1,
        }
    }

    #[tokio::test]
    async fn classify_chunk_texts_rejects_empty_definitions() {
        let config = ChunkClassificationConfig {
            definitions: Vec::new(),
            ..text_config(Default::default())
        };

        let error = classify_chunk_texts(&["text"], &config).await.unwrap_err();

        assert!(matches!(error, crate::XbergError::Validation { .. }), "{error}");
    }

    #[tokio::test]
    async fn classify_chunk_texts_of_no_texts_is_empty() {
        let outcome = classify_chunk_texts(&[], &text_config(Default::default()))
            .await
            .expect("nothing to classify");

        assert!(outcome.labels.is_empty());
        assert!(outcome.llm_usage.is_empty());
        assert!(outcome.warnings.is_empty());
    }

    #[tokio::test]
    async fn classify_chunk_texts_aligns_labels_with_the_input() {
        use crate::llm::usage::test_support::{answering_once, billed_reply};
        let reply = json!({"results": [
            {"index": 2, "labels": [{"label": "director_resignation"}]},
            {"index": 0, "labels": [{"label": "director_appointment"}]},
        ]})
        .to_string();
        let (_server, llm) = answering_once(billed_reply(Some(&reply), "stop")).await;

        let outcome = classify_chunk_texts(&["appointed", "", "resigned"], &text_config(llm))
            .await
            .expect("classification succeeds");

        let labels: Vec<Vec<&str>> = outcome
            .labels
            .iter()
            .map(|labels| labels.iter().map(|label| label.label.as_str()).collect())
            .collect();
        assert_eq!(
            labels,
            [vec!["director_appointment"], vec![], vec!["director_resignation"]]
        );
        let billed: Vec<Option<u64>> = outcome.llm_usage.iter().map(|usage| usage.total_tokens).collect();
        assert_eq!(billed, [Some(14)]);
        assert!(outcome.warnings.is_empty());
    }
}

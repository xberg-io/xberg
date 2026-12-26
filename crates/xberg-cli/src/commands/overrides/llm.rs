//! Resolving and propagating the shared `--api-key-file` / `XBERG_LLM_API_KEY` LLM API key.

use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use xberg::{ExtractionConfig, FileExtractionConfig, LlmConfig};

use crate::exit::{CliExit, ExitWith};

/// The key resolved for this run. Per-file batch configs are built after the overrides are applied,
/// and can add LLM sections the base config does not have.
static SHARED_KEY: OnceLock<String> = OnceLock::new();

/// Keep the resolved key for configs built later in this run.
pub(crate) fn remember_llm_api_key(key: String) {
    // The command line is parsed once per process, so a second key cannot differ. ~keep
    let _ = SHARED_KEY.set(key);
}

/// The key kept by [`remember_llm_api_key`].
pub(crate) fn shared_llm_api_key() -> Option<&'static str> {
    SHARED_KEY.get().map(String::as_str)
}

/// [`apply_llm_api_key`] for the sections a per-file batch config sets.
pub(crate) fn apply_llm_api_key_to_file_config(file: &mut FileExtractionConfig, key: &str) {
    let mut sections = ExtractionConfig {
        ocr: file.ocr.take(),
        structured_extraction: file.structured_extraction.take(),
        chunking: file.chunking.take(),
        translation: file.translation.take(),
        page_classification: file.page_classification.take(),
        chunk_classification: file.chunk_classification.take(),
        captioning: file.captioning.take(),
        image_classification: file.image_classification.take(),
        summarization: file.summarization.take(),
        ner: file.ner.take(),
        redaction: file.redaction.take(),
        ..Default::default()
    };
    apply_llm_api_key(&mut sections, key);
    file.ocr = sections.ocr;
    file.structured_extraction = sections.structured_extraction;
    file.chunking = sections.chunking;
    file.translation = sections.translation;
    file.page_classification = sections.page_classification;
    file.chunk_classification = sections.chunk_classification;
    file.captioning = sections.captioning;
    file.image_classification = sections.image_classification;
    file.summarization = sections.summarization;
    file.ner = sections.ner;
    file.redaction = sections.redaction;
}

/// Read the key held by an `--api-key-file`, without surrounding whitespace. Errors name the path
/// and never the content, and exit as usage errors.
pub(crate) fn read_api_key_file(path: &Path) -> Result<String> {
    api_key_of(path).exit_with(CliExit::Usage)
}

fn api_key_of(path: &Path) -> Result<String> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read the API key file '{}'", path.display()))?;
    let key = content.trim();
    if key.is_empty() {
        bail!("The API key file '{}' is empty", path.display());
    }
    Ok(key.to_string())
}

/// Resolve the LLM API key the CLI should propagate to every `LlmConfig` slot.
///
/// Precedence (highest first):
/// 1. The content of the `--api-key-file` (`file_key`).
/// 2. The `XBERG_LLM_API_KEY` environment variable.
/// 3. `None` — keep whatever the loaded config / inline JSON / overrides set.
///
/// Returns `None` when neither the key file nor the environment variable
/// supplies a non-empty value. In that case [`apply_llm_api_key`] is not
/// called and liter-llm's per-provider env-var fallback runs at request time.
///
/// The resolved source is logged at `info!` level; the key value itself is
/// never logged.
pub(crate) fn resolve_llm_api_key(file_key: Option<&str>) -> Option<String> {
    if let Some(key) = file_key.map(str::trim).filter(|s| !s.is_empty()) {
        tracing::info!(source = "api_key_file", "Resolved LLM API key from --api-key-file");
        return Some(key.to_string());
    }
    if let Ok(value) = std::env::var("XBERG_LLM_API_KEY")
        && !value.is_empty()
    {
        tracing::info!(source = "xberg_env", "Resolved LLM API key from XBERG_LLM_API_KEY");
        return Some(value);
    }
    None
}

/// Write `key` into every [`LlmConfig`] field of `config` whose `api_key` is
/// `None`. Existing non-`None` values (from the loaded config file or inline
/// JSON) take precedence over the resolved key — the CLI never silently
/// overrides explicit configuration.
pub(crate) fn apply_llm_api_key(config: &mut ExtractionConfig, key: &str) {
    fn fill(slot: &mut LlmConfig, key: &str) {
        if slot.api_key.is_none() {
            slot.api_key = Some(key.to_string());
        }
    }

    if let Some(ocr) = config.ocr.as_mut() {
        let stages = ocr.pipeline.iter_mut().flat_map(|pipeline| &mut pipeline.stages);
        for vlm in ocr
            .vlm_config
            .iter_mut()
            .chain(stages.filter_map(|stage| stage.vlm_config.as_mut()))
        {
            fill(vlm, key);
        }
    }

    if let Some(ext) = config.structured_extraction.as_mut() {
        fill(&mut ext.llm, key);
    }

    if let Some(chunking) = config.chunking.as_mut()
        && let Some(embedding) = chunking.embedding.as_mut()
        && let xberg::EmbeddingModelType::Llm { llm } = &mut embedding.model
    {
        fill(llm, key);
    }

    if let Some(translation) = config.translation.as_mut() {
        fill(&mut translation.llm, key);
    }

    if let Some(pc) = config.page_classification.as_mut() {
        fill(&mut pc.llm, key);
    }

    if let Some(cc) = config.chunk_classification.as_mut() {
        fill(&mut cc.llm, key);
    }

    if let Some(cap) = config.captioning.as_mut() {
        fill(&mut cap.llm, key);
    }

    if let Some(ic) = config.image_classification.as_mut() {
        fill(&mut ic.llm, key);
    }

    if let Some(sum) = config.summarization.as_mut()
        && let Some(llm) = sum.llm.as_mut()
    {
        fill(llm, key);
    }

    if let Some(ner) = config.ner.as_mut()
        && let Some(llm) = ner.llm.as_mut()
    {
        fill(llm, key);
    }

    if let Some(redaction) = config.redaction.as_mut()
        && let Some(ner) = redaction.ner.as_mut()
        && let Some(llm) = ner.llm.as_mut()
    {
        fill(llm, key);
    }
}

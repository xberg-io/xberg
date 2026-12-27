//! Cache command - Manage cache operations
//!
//! This module provides commands for cache management including statistics,
//! clearing, manifest generation, and model warming.

use anyhow::{Context, Result};
use serde_json::json;
#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "ocr-paddle",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
use std::path::Path;
use std::path::PathBuf;
use xberg::cache;
#[cfg(any(
    feature = "embeddings",
    feature = "ocr-paddle",
    feature = "layout-detection",
    feature = "ner-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
use xberg::service::cache_admin;

use crate::{WireFormat, style};

#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "ocr-paddle",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
use super::warm_report::print_warm_summary;

#[cfg(all(feature = "ocr-paddle", feature = "ocr-sceptre"))]
pub fn parse_nonempty_cache_dir(value: &str) -> std::result::Result<PathBuf, String> {
    let path = PathBuf::from(value);
    if path.as_os_str().is_empty() {
        return Err("classic OCR cache directory must not be empty".to_string());
    }
    Ok(path)
}

#[cfg(all(
    unix,
    any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "ocr-paddle",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )
))]
#[expect(
    clippy::print_stdout,
    reason = "the sealed file count is the command's stdout result"
)]
pub fn seal_model_store_command(root: PathBuf, format: WireFormat) -> Result<()> {
    let files = xberg::models::store::seal_model_store(&root).context("Failed to seal the model store")?;
    let manifest = root.join(xberg::models::store::MANIFEST_NAME);
    match format {
        WireFormat::Text => println!("Sealed {files} files into {}", manifest.display()),
        WireFormat::Json => println!("{}", json!({ "manifest": manifest, "files": files })),
        WireFormat::Toon => println!(
            "{}",
            serde_toon::to_string(&json!({ "manifest": manifest, "files": files }))?
        ),
    }
    Ok(())
}

/// Seed the complete bounded PaddleOCR and Sceptre model catalog.
#[cfg(all(feature = "ocr-paddle", feature = "ocr-sceptre"))]
#[expect(
    clippy::print_stdout,
    reason = "classic OCR seed manifest is the command's stdout result output"
)]
pub fn seed_classic_ocr_command(cache_dir: PathBuf, format: WireFormat) -> Result<()> {
    let manifest = xberg::classic_ocr_cache::seed_classic_ocr_cache(cache_dir)
        .context("Failed to seed the classic OCR model cache")?;
    match format {
        WireFormat::Text => {
            println!("{}", style::header("Classic OCR model cache seeded"));
            println!("{} {}", style::label("Directory:"), manifest.cache_dir.display());
            println!("{} {}", style::label("Catalog IDs:"), manifest.catalog_count);
            println!("{} {}", style::label("Artifacts:"), manifest.artifact_count);
            println!("{} {}", style::label("Bytes:"), manifest.total_size_bytes);
            for model in &manifest.models {
                println!("{} {}@{}:{}", model.backend, model.repo, model.revision, model.file);
            }
        }
        WireFormat::Json => println!(
            "{}",
            serde_json::to_string_pretty(&manifest).context("Failed to serialize classic OCR seed manifest to JSON")?
        ),
        WireFormat::Toon => println!(
            "{}",
            serde_toon::to_string(&manifest).context("Failed to serialize classic OCR seed manifest to TOON")?
        ),
    }
    Ok(())
}

/// Execute cache stats command
#[expect(
    clippy::print_stdout,
    reason = "cache statistics are the command's stdout result output"
)]
pub fn stats_command(cache_dir: Option<PathBuf>, format: WireFormat) -> Result<()> {
    let cache_path = resolve_cache_base(cache_dir);
    let cache_dir_str = cache_path.to_string_lossy();

    let stats = cache::get_cache_metadata(&cache_path).with_context(|| {
        format!(
            "Failed to get cache statistics from directory '{}'. Ensure the directory exists and is readable.",
            cache_dir_str
        )
    })?;

    match format {
        WireFormat::Text => {
            println!("{}", style::header("Cache Statistics"));
            println!("{}", style::dim("================"));
            println!("{} {}", style::label("Directory:"), style::success(&cache_dir_str));
            println!("{} {}", style::label("Total files:"), stats.total_files);
            println!("{} {:.2} MB", style::label("Total size:"), stats.total_size_mb);
            println!(
                "{} {:.2} MB",
                style::label("Available space:"),
                stats.available_space_mb
            );
            println!(
                "{} {:.2} days",
                style::label("Oldest file age:"),
                stats.oldest_file_age_days
            );
            println!(
                "{} {:.2} days",
                style::label("Newest file age:"),
                stats.newest_file_age_days
            );
        }
        WireFormat::Json => {
            let output = json!({
                "directory": cache_dir_str,
                "total_files": stats.total_files,
                "total_size_mb": stats.total_size_mb,
                "available_space_mb": stats.available_space_mb,
                "oldest_file_age_days": stats.oldest_file_age_days,
                "newest_file_age_days": stats.newest_file_age_days,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&output).context("Failed to serialize cache statistics to JSON")?
            );
        }
        WireFormat::Toon => {
            let output = json!({
                "directory": cache_dir_str,
                "total_files": stats.total_files,
                "total_size_mb": stats.total_size_mb,
                "available_space_mb": stats.available_space_mb,
                "oldest_file_age_days": stats.oldest_file_age_days,
                "newest_file_age_days": stats.newest_file_age_days,
            });
            println!(
                "{}",
                serde_toon::to_string(&output).context("Failed to serialize cache statistics to TOON")?
            );
        }
    }

    Ok(())
}

/// Clear the Xberg-managed cache. Shared Hugging Face cache files are excluded.
#[expect(
    clippy::print_stdout,
    reason = "cache clear summary is the command's stdout result output"
)]
pub fn clear_command(cache_dir: Option<PathBuf>, format: WireFormat) -> Result<()> {
    let cache_path = resolve_cache_base(cache_dir);
    let cache_dir_str = cache_path.to_string_lossy();

    let (removed_files, freed_mb) = cache::clear_cache_directory(&cache_path).with_context(|| {
        format!(
            "Failed to clear cache directory '{}'. Ensure you have write permissions.",
            cache_dir_str
        )
    })?;

    match format {
        WireFormat::Text => {
            println!("{}", style::success("Xberg-managed cache cleared successfully"));
            println!("Shared Hugging Face Hub cache files were not removed.");
            println!("{} {}", style::label("Directory:"), style::success(&cache_dir_str));
            println!("{} {}", style::label("Removed files:"), removed_files);
            println!("{} {:.2} MB", style::label("Freed space:"), freed_mb);
        }
        WireFormat::Json => {
            let output = json!({
                "directory": cache_dir_str,
                "removed_files": removed_files,
                "freed_mb": freed_mb,
                "hugging_face_cache_cleared": false,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&output).context("Failed to serialize cache clear results to JSON")?
            );
        }
        WireFormat::Toon => {
            let output = json!({
                "directory": cache_dir_str,
                "removed_files": removed_files,
                "freed_mb": freed_mb,
                "hugging_face_cache_cleared": false,
            });
            println!(
                "{}",
                serde_toon::to_string(&output).context("Failed to serialize cache clear results to TOON")?
            );
        }
    }

    Ok(())
}

/// Execute cache manifest command - outputs expected model files with checksums.
pub fn manifest_command(format: WireFormat) -> Result<()> {
    let entries = xberg::models::manifest();
    if entries.is_empty() {
        anyhow::bail!(
            "manifest command unavailable: no model family with pinned files is compiled in; build xberg-cli with \
             at least one of --features \"ocr\", \"ocr-paddle\", \"layout-detection\", \"ner-onnx\", \"embeddings\", \
             \"transcription\", \"classification-onnx\", \"captioning-onnx\" or a \"ocr-candle-*\" feature"
        );
    }
    print_manifest(format, &entries)
}

/// Print the model manifest as a human-readable table.
#[expect(
    clippy::print_stdout,
    reason = "model manifest is the command's stdout result output"
)]
fn print_manifest_text(entries: &[xberg::ModelManifestEntry], version: &str, total_size_bytes: u64) {
    println!(
        "{} {}",
        style::header("Model Manifest"),
        style::dim(&format!("(xberg {version})"))
    );
    println!("{}", style::dim("===================================="));
    println!(
        "{:<50} {:>12} {}",
        style::label("PATH"),
        style::label("SIZE"),
        style::label("SHA256")
    );
    println!("{}", style::dim(&format!("{:<50} {:>12} ------", "----", "----")));
    for entry in entries {
        let size_str = if entry.size_bytes > 0 {
            format!("{:.1} MB", entry.size_bytes as f64 / 1_048_576.0)
        } else {
            "unknown".to_string()
        };
        let sha_display = if entry.sha256.len() >= 12 {
            &entry.sha256[..12]
        } else if entry.sha256.is_empty() {
            "-"
        } else {
            &entry.sha256
        };
        println!(
            "{:<50} {:>12} {}",
            format!("{}/{}", entry.repo, entry.relative_path),
            size_str,
            style::dim(sha_display)
        );
    }
    println!();
    println!(
        "{} {} files, {:.1} MB",
        style::label("Total:"),
        entries.len(),
        total_size_bytes as f64 / 1_048_576.0
    );
}

/// The machine-readable form of the model manifest.
fn manifest_report(entries: &[xberg::ModelManifestEntry]) -> serde_json::Value {
    json!({
        "xberg_version": env!("CARGO_PKG_VERSION"),
        "total_size_bytes": entries.iter().map(|e| e.size_bytes).sum::<u64>(),
        "model_count": entries.len(),
        "models": entries,
    })
}

#[expect(
    clippy::print_stdout,
    reason = "model manifest is the command's stdout result output"
)]
fn print_manifest(format: WireFormat, entries: &[xberg::ModelManifestEntry]) -> Result<()> {
    let total_size_bytes: u64 = entries.iter().map(|e| e.size_bytes).sum();
    let version = env!("CARGO_PKG_VERSION");

    match format {
        WireFormat::Text => print_manifest_text(entries, version, total_size_bytes),
        WireFormat::Json => {
            println!(
                "{}",
                serde_json::to_string_pretty(&manifest_report(entries))
                    .context("Failed to serialize manifest to JSON")?
            );
        }
        WireFormat::Toon => {
            println!(
                "{}",
                serde_toon::to_string(&manifest_report(entries)).context("Failed to serialize manifest to TOON")?
            );
        }
    }

    Ok(())
}

/// Feature-gated options for [`warm_command`], bundled so the command function itself
/// stays within the CLI's parameter-count limit. Each field only exists when its owning
/// feature is enabled, mirroring the `warm` subcommand's own `#[cfg]`-gated CLI flags. ~keep
#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "ocr-paddle",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
#[derive(Debug, Default)]
pub struct WarmOptions {
    #[cfg(feature = "embeddings")]
    pub all_embeddings: bool,
    #[cfg(feature = "embeddings")]
    pub embedding_model: Option<String>,
    #[cfg(feature = "layout-detection")]
    pub all_table_models: bool,
    #[cfg(feature = "layout-detection")]
    pub layout_model: Option<String>,
    #[cfg(feature = "tree-sitter")]
    pub all_grammars: bool,
    #[cfg(feature = "tree-sitter")]
    pub grammar_groups: Option<Vec<String>>,
    #[cfg(feature = "tree-sitter")]
    pub grammars: Option<Vec<String>>,
    #[cfg(feature = "ner-onnx")]
    pub ner: bool,
    #[cfg(feature = "ner-onnx")]
    pub ner_model: Option<String>,
    #[cfg(feature = "ner-onnx")]
    pub all_ner_models: bool,
    #[cfg(feature = "reranker")]
    pub all_reranker_models: bool,
    #[cfg(feature = "reranker")]
    pub reranker_model: Option<String>,
    #[cfg(feature = "sparse-embeddings")]
    pub all_sparse_embedding_models: bool,
    #[cfg(feature = "sparse-embeddings")]
    pub sparse_embedding_model: Option<String>,
    #[cfg(feature = "late-interaction")]
    pub all_late_interaction_models: bool,
    #[cfg(feature = "late-interaction")]
    pub late_interaction_model: Option<String>,
    #[cfg(feature = "transcription")]
    pub all_whisper_models: bool,
    #[cfg(feature = "transcription")]
    pub whisper_model: Option<String>,
    #[cfg(any(feature = "captioning-onnx", feature = "classification-onnx"))]
    pub onnx: super::onnx_candidates::StageSelection,
    /// Tesseract model sets to warm; empty means the default set.
    #[cfg(any(feature = "ocr", feature = "ocr-paddle"))]
    pub tessdata_models: Vec<xberg::TessdataModel>,
    /// Tesseract languages to warm; empty means every pinned language.
    #[cfg(any(feature = "ocr", feature = "ocr-paddle"))]
    pub tessdata_languages: Vec<String>,
    /// Warm only Tesseract models, skipping every other model family.
    #[cfg(any(feature = "ocr", feature = "ocr-paddle"))]
    pub tessdata_only: bool,
}

/// Resolve the Hugging Face cache label shown in the warm summary: `Some` only when at
/// least one requested model source actually reads the HF cache (ocr-paddle always does;
/// embeddings/ner-onnx depend on what was requested). `--tessdata-only` skips every other
/// family, so it never reads the HF cache.
#[cfg(any(
    feature = "embeddings",
    feature = "ner-onnx",
    feature = "ocr-paddle",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
fn resolve_hf_cache_label(
    hf_cache_dir: &Option<PathBuf>,
    #[cfg_attr(
        not(any(
            feature = "embeddings",
            feature = "ner-onnx",
            feature = "ocr",
            feature = "ocr-paddle",
            feature = "reranker",
            feature = "sparse-embeddings",
            feature = "late-interaction",
            feature = "transcription"
        )),
        allow(unused_variables)
    )]
    options: &WarmOptions,
) -> Option<String> {
    #[cfg(any(feature = "ocr", feature = "ocr-paddle"))]
    if options.tessdata_only {
        return None;
    }
    let uses_hf_cache = {
        #[cfg(feature = "ocr-paddle")]
        {
            true
        }
        #[cfg(not(feature = "ocr-paddle"))]
        {
            false
        }
    } || {
        #[cfg(feature = "embeddings")]
        {
            options.all_embeddings || options.embedding_model.is_some()
        }
        #[cfg(not(feature = "embeddings"))]
        {
            false
        }
    } || {
        #[cfg(feature = "ner-onnx")]
        {
            options.ner || options.ner_model.is_some() || options.all_ner_models
        }
        #[cfg(not(feature = "ner-onnx"))]
        {
            false
        }
    } || {
        #[cfg(feature = "reranker")]
        {
            options.all_reranker_models || options.reranker_model.is_some()
        }
        #[cfg(not(feature = "reranker"))]
        {
            false
        }
    } || {
        #[cfg(feature = "sparse-embeddings")]
        {
            options.all_sparse_embedding_models || options.sparse_embedding_model.is_some()
        }
        #[cfg(not(feature = "sparse-embeddings"))]
        {
            false
        }
    } || {
        #[cfg(feature = "late-interaction")]
        {
            options.all_late_interaction_models || options.late_interaction_model.is_some()
        }
        #[cfg(not(feature = "late-interaction"))]
        {
            false
        }
    } || {
        #[cfg(feature = "transcription")]
        {
            options.all_whisper_models || options.whisper_model.is_some()
        }
        #[cfg(not(feature = "transcription"))]
        {
            false
        }
    } || {
        #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
        {
            !options.onnx.is_empty()
        }
        #[cfg(not(any(feature = "classification-onnx", feature = "captioning-onnx")))]
        {
            false
        }
    };
    uses_hf_cache.then(|| {
        hf_cache_dir
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "HF_HUB_CACHE/HF_HOME/platform default".to_string())
    })
}

#[cfg(feature = "layout-detection")]
fn parse_layout_model(layout_model: Option<&str>) -> Result<xberg::LayoutDetectionModel> {
    match layout_model {
        Some(name) => name.parse().map_err(|error: xberg::XbergError| {
            let error = anyhow::anyhow!("Invalid --layout-model: {error}");
            crate::exit::CliError::tagged(crate::exit::CliExit::Usage, error)
        }),
        None => Ok(xberg::LayoutDetectionModel::default()),
    }
}

/// Whether the selected layout model has weights beyond the always-warmed RT-DETR and TATR.
///
/// This is independent of `--all-table-models`: that flag only fetches the full set when RT-DETR
/// and TATR are not yet cached, so it cannot be relied on to include the selected model.
#[cfg(feature = "layout-detection")]
fn selected_model_needs_download(selected: xberg::LayoutDetectionModel) -> bool {
    matches!(
        selected,
        xberg::LayoutDetectionModel::PpDocLayoutV3 | xberg::LayoutDetectionModel::PpDocLayoutV4
    )
}

/// The model families this binary fetches before Tesseract's: PaddleOCR, formula recognition
/// and layout.
#[cfg(any(feature = "ocr-paddle", feature = "layout-detection"))]
fn vision_warm_options(
    #[cfg_attr(not(feature = "layout-detection"), allow(unused_variables))] options: &WarmOptions,
    cache_dir: Option<&Path>,
) -> Result<cache_admin::WarmOptions> {
    #[allow(unused_mut)]
    let mut warm = cache_admin::WarmOptions::for_extraction(cache_dir);

    #[cfg(feature = "layout-detection")]
    {
        let selected = parse_layout_model(options.layout_model.as_deref())?;
        if let Some(layout) = warm.layout.as_mut() {
            if options.all_table_models {
                layout.set = cache_admin::LayoutSet::AllTables;
            }
            layout.extra_model = selected_model_needs_download(selected).then_some(selected);
        }
    }

    Ok(warm)
}

/// The embedding presets to fetch into `hf_cache_dir`.
#[cfg(feature = "embeddings")]
fn embedding_warm_options(
    presets: &[xberg::EmbeddingPreset],
    hf_cache_dir: Option<PathBuf>,
) -> cache_admin::WarmOptions {
    let mut warm = cache_admin::WarmOptions::default();
    warm.embedding_presets
        .extend(presets.iter().map(|preset| preset.name.clone()));
    warm.embedding_cache_dir = hf_cache_dir;
    warm
}

/// Fetch the models `options` names and add their labels to the summary lists.
#[cfg(any(
    feature = "embeddings",
    feature = "ocr-paddle",
    feature = "layout-detection",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
fn warm_shared_models(
    options: &cache_admin::WarmOptions,
    downloaded: &mut Vec<String>,
    #[cfg(feature = "layout-detection")] already_cached: &mut Vec<String>,
) -> Result<()> {
    for model in cache_admin::warm(options).map_err(warm_failure)?.models {
        match model.status {
            cache_admin::WarmStatus::AlreadyCached => {
                // Only the layout and formula sets report this, and both need `layout-detection`. ~keep
                #[cfg(feature = "layout-detection")]
                already_cached.push(model.label);
            }
            cache_admin::WarmStatus::Downloaded | cache_admin::WarmStatus::Available => {
                downloaded.push(model.label);
            }
        }
    }
    Ok(())
}

/// Word a failed warm-up. A missing dependency stays in the error chain, which sets the exit code.
#[cfg(any(
    feature = "embeddings",
    feature = "ocr-paddle",
    feature = "layout-detection",
    feature = "ner-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
fn warm_failure(error: cache_admin::WarmError) -> anyhow::Error {
    use cache_admin::WarmError;

    let context = error.to_string();
    match error {
        WarmError::PaddleOcr(source) => anyhow::Error::new(source).context("Failed to download PaddleOCR v2 models"),
        WarmError::FormulaRecognition(source) => anyhow::Error::new(source).context(context),
        WarmError::Layout(source) | WarmError::LayoutModel { source, .. } => anyhow::anyhow!(source).context(context),
        WarmError::Embedding { source, .. } => anyhow::anyhow!("{context}: {source}"),
        WarmError::Reranker { source, .. }
        | WarmError::SparseEmbedding { source, .. }
        | WarmError::LateInteraction { source, .. }
        | WarmError::Ner { source, .. } => anyhow::Error::new(source).context(context),
        WarmError::Whisper { source, .. } => anyhow::anyhow!(source).context(context),
        other => anyhow::Error::new(other),
    }
}

/// The presets one retrieval family's `--all-*-models` flag and `--*-model` name select.
#[cfg(any(feature = "reranker", feature = "sparse-embeddings", feature = "late-interaction"))]
fn select_presets(
    family: &str,
    all: bool,
    name: Option<&str>,
    every_model: impl FnOnce() -> Vec<String>,
    accepted: Vec<String>,
) -> Result<Vec<String>> {
    if all {
        return Ok(every_model());
    }
    match name {
        None => Ok(Vec::new()),
        Some(name) if accepted.iter().any(|preset| preset == name) => Ok(vec![name.to_string()]),
        Some(name) => {
            let error = anyhow::anyhow!("Unknown {family} preset '{name}'. Available: {}", accepted.join(", "));
            Err(crate::exit::CliError::tagged(crate::exit::CliExit::Usage, error))
        }
    }
}

/// The Whisper models that `--all-whisper-models` or `--whisper-model` asks for.
#[cfg(feature = "transcription")]
fn select_whisper_models(all: bool, name: Option<&str>) -> Result<Vec<xberg::WhisperModel>> {
    if all {
        return Ok(cache_admin::WHISPER_MODELS.to_vec());
    }
    let Some(name) = name else {
        return Ok(Vec::new());
    };
    serde_json::from_value(serde_json::Value::from(name))
        .map(|model| vec![model])
        .map_err(|_| {
            let error =
                anyhow::anyhow!("Unknown Whisper model '{name}'. Available: tiny, base, small, medium, large_v3");
            crate::exit::CliError::tagged(crate::exit::CliExit::Usage, error)
        })
}

/// The reranker, sparse, late-interaction and Whisper models to fetch into `hf_cache_dir`.
#[cfg(any(
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
// Each field exists only with its feature, so struct-update syntax is needless in some builds. ~keep
#[allow(clippy::field_reassign_with_default)]
fn retrieval_warm_options(options: &WarmOptions, hf_cache_dir: Option<PathBuf>) -> Result<cache_admin::WarmOptions> {
    let mut warm = cache_admin::WarmOptions::default();
    warm.hf_cache_dir = hf_cache_dir;

    #[cfg(feature = "reranker")]
    {
        warm.reranker_presets = select_presets(
            "reranker",
            options.all_reranker_models,
            options.reranker_model.as_deref(),
            // The accepted names include aliases, which would fetch a model twice. ~keep
            || {
                xberg::reranking::RERANKER_PRESETS
                    .iter()
                    .map(|preset| preset.name.clone())
                    .collect()
            },
            xberg::list_reranker_presets(),
        )?;
    }
    #[cfg(feature = "sparse-embeddings")]
    {
        warm.sparse_embedding_presets = select_presets(
            "sparse embedding",
            options.all_sparse_embedding_models,
            options.sparse_embedding_model.as_deref(),
            xberg::list_sparse_embedding_presets,
            xberg::list_sparse_embedding_presets(),
        )?;
    }
    #[cfg(feature = "late-interaction")]
    {
        warm.late_interaction_presets = select_presets(
            "late-interaction",
            options.all_late_interaction_models,
            options.late_interaction_model.as_deref(),
            xberg::list_late_interaction_presets,
            xberg::list_late_interaction_presets(),
        )?;
    }
    #[cfg(feature = "transcription")]
    {
        warm.whisper_models = select_whisper_models(options.all_whisper_models, options.whisper_model.as_deref())?;
    }

    Ok(warm)
}

/// Download (or confirm already cached) the Tesseract language data files of each requested
/// model set into `<cache>/tessdata/<model>`, the directory OCR resolves that set from.
///
/// Needs only native Tesseract OCR (`ocr`, which `ocr-paddle` implies), in a build that has the
/// `warm` command at all.
#[cfg(all(
    any(feature = "ocr", feature = "ocr-paddle"),
    any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "ocr-paddle",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )
))]
fn warm_tessdata(
    cache_base: &Path,
    options: &WarmOptions,
    downloaded: &mut Vec<String>,
    already_cached: &mut Vec<String>,
) -> Result<()> {
    if !tessdata_requested(options) {
        return Ok(());
    }
    let (models, languages) = (&options.tessdata_models, &options.tessdata_languages);
    let default_models = [xberg::TessdataModel::default()];
    let models = if models.is_empty() {
        &default_models[..]
    } else {
        models.as_slice()
    };
    for &model in models {
        let manager =
            xberg::ocr::TessdataManager::for_model(Some(cache_base.join("tessdata").join(model.as_str())), model);
        let newly_downloaded = if languages.is_empty() {
            manager.ensure_all_languages()
        } else {
            manager.ensure_languages(&languages.iter().map(String::as_str).collect::<Vec<_>>())
        }
        .with_context(|| format!("Failed to download tessdata_{model} files"))?;

        let scope = if languages.is_empty() {
            "all languages".to_string()
        } else {
            languages.join(", ")
        };
        if newly_downloaded > 0 {
            downloaded.push(format!("tessdata_{model} ({newly_downloaded} languages)"));
        } else {
            already_cached.push(format!("tessdata_{model} ({scope})"));
        }
    }
    Ok(())
}

/// Whether `warm` fetches Tesseract models: always in a PaddleOCR build, which warmed them before
/// the `ocr`-only builds had the command, otherwise only when a `--tessdata-*` flag asks, so
/// warming another family does not first download every pinned language.
#[cfg(all(
    any(feature = "ocr", feature = "ocr-paddle"),
    any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "ocr-paddle",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )
))]
fn tessdata_requested(options: &WarmOptions) -> bool {
    cfg!(feature = "ocr-paddle")
        || options.tessdata_only
        || !options.tessdata_models.is_empty()
        || !options.tessdata_languages.is_empty()
}

/// The embedding presets that `--all-embeddings` or `--embedding-model` asks for.
#[cfg(feature = "embeddings")]
fn select_embedding_presets(
    all_embeddings: bool,
    embedding_model: Option<&str>,
) -> Result<Vec<xberg::EmbeddingPreset>> {
    let presets = if all_embeddings {
        xberg::list_embedding_presets()
            .into_iter()
            .filter_map(|name| xberg::get_embedding_preset(&name))
            .collect()
    } else if let Some(name) = embedding_model {
        match xberg::get_embedding_preset(name) {
            Some(preset) => vec![preset],
            None => {
                let available = xberg::list_embedding_presets();
                let error = anyhow::anyhow!(
                    "Unknown embedding preset '{}'. Available: {}",
                    name,
                    available.join(", ")
                );
                return Err(crate::exit::CliError::tagged(crate::exit::CliExit::Usage, error));
            }
        }
    } else {
        vec![]
    };
    Ok(presets)
}

/// Download the requested tree-sitter grammar(s).
#[cfg(feature = "tree-sitter")]
fn warm_tree_sitter_grammars(
    all_grammars: bool,
    grammar_groups: Option<Vec<String>>,
    grammars: Option<Vec<String>>,
    downloaded: &mut Vec<String>,
    already_cached: &mut Vec<String>,
) -> Result<()> {
    let pack = tree_sitter_language_pack::Pack::new();
    if all_grammars {
        let count = pack
            .download_all()
            .context("Failed to download all tree-sitter grammars")?;
        if count > 0 {
            downloaded.push(format!("tree-sitter grammars ({count} languages)"));
        } else {
            already_cached.push("tree-sitter grammars (all)".to_string());
        }
    } else if let Some(ref groups) = grammar_groups {
        for group in groups {
            pack.download_group(group)
                .context("Failed to download tree-sitter grammar groups")?;
        }
        downloaded.push(format!("tree-sitter grammars (groups: {})", groups.join(", ")));
    } else if let Some(ref langs) = grammars {
        let count = pack
            .download(langs.clone())
            .context("Failed to download tree-sitter grammars")?;
        if count > 0 {
            downloaded.push(format!("tree-sitter grammars ({count} languages)"));
        } else {
            already_cached.push(format!("tree-sitter grammars ({})", langs.join(", ")));
        }
    }
    Ok(())
}

/// Download the requested GLiNER NER model(s) into `hf_cache_dir`.
#[cfg(feature = "ner-onnx")]
// Each field exists only with its feature, so struct-update syntax is needless in some builds. ~keep
#[allow(clippy::field_reassign_with_default)]
fn warm_ner_models(
    ner: bool,
    ner_model: Option<String>,
    all_ner_models: bool,
    hf_cache_dir: Option<PathBuf>,
    downloaded: &mut Vec<String>,
) -> Result<()> {
    let ner_models: Vec<String> = ner_model.into_iter().collect();
    if ner || !ner_models.is_empty() || all_ner_models {
        let mut warm = cache_admin::WarmOptions::default();
        warm.ner_models = crate::commands::ner::select_models(ner, ner_models, all_ner_models)?;
        warm.ner_cache_dir = hf_cache_dir;
        let report = cache_admin::warm(&warm)
            .map_err(warm_failure)
            .context("Failed to download GLiNER NER models")?;
        // The report lists the models in the order they were asked for. ~keep
        downloaded.extend(
            warm.ner_models
                .iter()
                .zip(report.models)
                .map(|(model, warmed)| ner_summary(model, warmed)),
        );
    }
    Ok(())
}

/// The summary line of a warmed NER model, naming the files a local caller may see.
#[cfg(feature = "ner-onnx")]
fn ner_summary(model: &str, warmed: cache_admin::WarmedModel) -> String {
    match warmed.path {
        Some(path) => format!("ner gliner ({model} -> {} (Hugging Face cache))", path.display()),
        None => warmed.label,
    }
}

/// Warm every model family this binary was built with. Kept separate from [`warm_command`] so the
/// command reads as setup, one call and a summary while each family keeps its own feature gate.
#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "ocr-paddle",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
fn warm_model_families(
    options: &WarmOptions,
    #[cfg_attr(not(any(feature = "ocr", feature = "ocr-paddle")), allow(unused_variables))] cache_base: &Path,
    #[cfg(any(feature = "ocr-paddle", feature = "layout-detection"))] cache_dir: Option<&Path>,
    #[cfg(any(
        feature = "embeddings",
        feature = "ner-onnx",
        feature = "ocr-paddle",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    hf_cache_dir: &Option<PathBuf>,
    downloaded: &mut Vec<String>,
    #[cfg(any(
        feature = "ocr",
        feature = "ocr-paddle",
        feature = "layout-detection",
        feature = "tree-sitter",
        feature = "formula-recognition"
    ))]
    already_cached: &mut Vec<String>,
    #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))] candidates: &mut Vec<
        super::onnx_candidates::CandidateSummary,
    >,
) -> Result<()> {
    #[cfg(any(feature = "ocr", feature = "ocr-paddle"))]
    if options.tessdata_only {
        return warm_tessdata(cache_base, options, downloaded, already_cached);
    }

    // Resolved before the first download, so an unknown preset name fails at once. ~keep
    #[cfg(feature = "embeddings")]
    let embedding_presets = select_embedding_presets(options.all_embeddings, options.embedding_model.as_deref())?;

    #[cfg(any(
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    let retrieval = retrieval_warm_options(options, hf_cache_dir.clone())?;

    #[cfg(any(feature = "ocr-paddle", feature = "layout-detection"))]
    {
        let vision = vision_warm_options(options, cache_dir)?;
        warm_shared_models(
            &vision,
            downloaded,
            #[cfg(feature = "layout-detection")]
            already_cached,
        )?;
    }

    #[cfg(any(feature = "ocr", feature = "ocr-paddle"))]
    warm_tessdata(cache_base, options, downloaded, already_cached)?;

    #[cfg(feature = "embeddings")]
    warm_shared_models(
        &embedding_warm_options(&embedding_presets, hf_cache_dir.clone()),
        downloaded,
        #[cfg(feature = "layout-detection")]
        already_cached,
    )?;

    #[cfg(any(
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    warm_shared_models(
        &retrieval,
        downloaded,
        #[cfg(feature = "layout-detection")]
        already_cached,
    )?;

    #[cfg(feature = "tree-sitter")]
    warm_tree_sitter_grammars(
        options.all_grammars,
        options.grammar_groups.clone(),
        options.grammars.clone(),
        downloaded,
        already_cached,
    )?;

    #[cfg(feature = "ner-onnx")]
    warm_ner_models(
        options.ner,
        options.ner_model.clone(),
        options.all_ner_models,
        hf_cache_dir.clone(),
        downloaded,
    )?;

    #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
    if !options.onnx.is_empty() {
        *candidates = super::onnx_candidates::stage_and_prepare(&options.onnx, hf_cache_dir.as_deref())?;
        downloaded.extend(
            candidates
                .iter()
                .map(|candidate| format!("{}/{} (staged and prepared)", candidate.feature, candidate.candidate)),
        );
    }

    Ok(())
}

/// Execute cache warm command - eagerly downloads all models.
#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "ocr-paddle",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
pub fn warm_command(cache_dir: Option<PathBuf>, format: WireFormat, options: WarmOptions) -> Result<()> {
    #[cfg(any(
        feature = "embeddings",
        feature = "ner-onnx",
        feature = "ocr-paddle",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    let hf_cache_dir = cache_dir.clone();
    #[cfg(any(
        feature = "embeddings",
        feature = "ner-onnx",
        feature = "ocr-paddle",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    let hf_cache_label = resolve_hf_cache_label(&hf_cache_dir, &options);
    #[cfg(not(any(
        feature = "embeddings",
        feature = "ner-onnx",
        feature = "ocr-paddle",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )))]
    let hf_cache_label: Option<String> = None;
    let cache_base = resolve_cache_base(cache_dir.clone());

    let mut downloaded: Vec<String> = Vec::new();
    #[cfg(any(
        feature = "ocr",
        feature = "ocr-paddle",
        feature = "layout-detection",
        feature = "tree-sitter",
        feature = "formula-recognition"
    ))]
    let mut already_cached: Vec<String> = Vec::new();
    #[cfg(not(any(
        feature = "ocr",
        feature = "ocr-paddle",
        feature = "layout-detection",
        feature = "tree-sitter",
        feature = "formula-recognition"
    )))]
    let already_cached: Vec<String> = Vec::new();

    #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
    let mut candidates: Vec<super::onnx_candidates::CandidateSummary> = Vec::new();

    warm_model_families(
        &options,
        &cache_base,
        #[cfg(any(feature = "ocr-paddle", feature = "layout-detection"))]
        cache_dir.as_deref(),
        #[cfg(any(
            feature = "embeddings",
            feature = "ner-onnx",
            feature = "ocr-paddle",
            feature = "classification-onnx",
            feature = "captioning-onnx",
            feature = "reranker",
            feature = "sparse-embeddings",
            feature = "late-interaction",
            feature = "transcription"
        ))]
        &hf_cache_dir,
        &mut downloaded,
        #[cfg(any(
            feature = "ocr",
            feature = "ocr-paddle",
            feature = "layout-detection",
            feature = "tree-sitter",
            feature = "formula-recognition"
        ))]
        &mut already_cached,
        #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
        &mut candidates,
    )?;

    print_warm_summary(
        format,
        &cache_base,
        &hf_cache_label,
        &downloaded,
        &already_cached,
        #[cfg(any(feature = "classification-onnx", feature = "captioning-onnx"))]
        &candidates,
    )
}

/// Resolve the cache base directory.
///
/// An explicit `--cache-dir` wins; otherwise this is the same root the library reads from
/// (`XBERG_CACHE_DIR`, then the platform cache directory), so `cache warm` stages models
/// where `serve` and `extract` look for them, and `cache stats` and `cache clear` see the
/// results they cached.
fn resolve_cache_base(cache_dir: Option<PathBuf>) -> PathBuf {
    cache_dir.unwrap_or_else(xberg::cache::resolve_cache_base_dir)
}

#[cfg(all(test, feature = "ocr-paddle", feature = "ocr-sceptre"))]
mod classic_ocr_seed_tests {
    use super::*;

    #[test]
    fn should_reject_an_empty_classic_ocr_cache_path() {
        let error = parse_nonempty_cache_dir("").expect_err("empty path must fail");
        assert_eq!(error, "classic OCR cache directory must not be empty");
    }

    #[test]
    fn should_preserve_a_nonempty_classic_ocr_cache_path() {
        assert_eq!(
            parse_nonempty_cache_dir("/opt/xberg/ocr").unwrap(),
            PathBuf::from("/opt/xberg/ocr")
        );
    }
}

#[cfg(all(test, feature = "layout-detection"))]
mod layout_warm_tests {
    use super::*;

    #[test]
    fn only_pp_doclayout_v3_and_v4_need_an_extra_download() {
        assert!(selected_model_needs_download(
            xberg::LayoutDetectionModel::PpDocLayoutV3
        ));
        assert!(selected_model_needs_download(
            xberg::LayoutDetectionModel::PpDocLayoutV4
        ));
        assert!(!selected_model_needs_download(xberg::LayoutDetectionModel::RtDetr));
    }

    #[test]
    fn layout_model_flag_defaults_to_rtdetr_and_rejects_unknown_names() {
        assert_eq!(parse_layout_model(None).unwrap(), xberg::LayoutDetectionModel::RtDetr);
        assert_eq!(
            parse_layout_model(Some("pp_doc_layout_v3")).unwrap(),
            xberg::LayoutDetectionModel::PpDocLayoutV3
        );
        assert_eq!(
            parse_layout_model(Some("pp_doc_layout_v4")).unwrap(),
            xberg::LayoutDetectionModel::PpDocLayoutV4
        );
        let error = parse_layout_model(Some("yolo")).unwrap_err();
        assert!(error.to_string().contains("Invalid --layout-model"));
        assert_eq!(crate::exit::exit_code(&error), crate::exit::CliExit::Usage);
    }
}

#[cfg(all(
    test,
    any(feature = "ocr", feature = "ocr-paddle"),
    any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "ocr-paddle",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )
))]
mod tessdata_warm_tests {
    use super::*;

    #[test]
    fn tessdata_is_warmed_without_a_flag_only_in_paddle_ocr_builds() {
        assert_eq!(
            tessdata_requested(&WarmOptions::default()),
            cfg!(feature = "ocr-paddle")
        );
        assert!(tessdata_requested(&WarmOptions {
            tessdata_languages: vec!["eng".to_string()],
            ..Default::default()
        }));
        assert!(tessdata_requested(&WarmOptions {
            tessdata_models: vec![xberg::TessdataModel::Best],
            ..Default::default()
        }));
    }
    /// Only a build without `ocr-paddle` leaves this term as the sole reason tessdata is requested.
    #[test]
    fn tessdata_only_alone_requests_tessdata() {
        assert!(tessdata_requested(&WarmOptions {
            tessdata_only: true,
            ..Default::default()
        }));
    }

    /// Every model flag a build knows, set at once, to show `--tessdata-only` outranks all of them.
    fn options_selecting_every_family(tessdata_only: bool) -> WarmOptions {
        #[allow(unused_mut)]
        let mut options = WarmOptions {
            tessdata_only,
            tessdata_models: vec![xberg::TessdataModel::Fast],
            tessdata_languages: vec!["eng".to_string()],
            ..Default::default()
        };
        #[cfg(feature = "embeddings")]
        {
            options.embedding_model = Some("balanced".to_string());
        }
        #[cfg(feature = "layout-detection")]
        {
            options.all_table_models = true;
        }
        #[cfg(feature = "tree-sitter")]
        {
            options.all_grammars = true;
        }
        #[cfg(feature = "ner-onnx")]
        {
            options.ner = true;
        }
        #[cfg(feature = "reranker")]
        {
            options.all_reranker_models = true;
        }
        #[cfg(feature = "transcription")]
        {
            options.all_whisper_models = true;
        }
        options
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "ner-onnx",
        feature = "ocr-paddle",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    #[test]
    fn tessdata_only_never_labels_a_hugging_face_cache() {
        let hf_cache = Some(PathBuf::from("/hf"));
        assert_eq!(
            resolve_hf_cache_label(&hf_cache, &options_selecting_every_family(true)),
            None
        );
        assert_eq!(
            resolve_hf_cache_label(&hf_cache, &options_selecting_every_family(false)),
            Some("/hf".to_string())
        );
    }

    #[test]
    fn tessdata_only_warm_fetches_no_other_model_family() {
        let cache = tempfile::tempdir().unwrap();
        let tessdata = cache.path().join("tessdata").join("fast");
        std::fs::create_dir_all(&tessdata).unwrap();
        std::fs::write(tessdata.join("eng.traineddata"), b"cached").unwrap();

        warm_command(
            Some(cache.path().to_path_buf()),
            WireFormat::Json,
            options_selecting_every_family(true),
        )
        .expect("a tessdata-only warm of a cached language must succeed without touching other families");

        let mut top_level: Vec<String> = std::fs::read_dir(cache.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        top_level.sort();
        assert_eq!(top_level, ["tessdata"]);
    }
}

#[cfg(all(
    test,
    any(
        feature = "ocr",
        feature = "ocr-paddle",
        feature = "layout-detection",
        feature = "ner-onnx"
    )
))]
mod manifest_report_tests {
    use super::*;

    #[test]
    fn manifest_report_lists_the_model_registry() {
        let entries = xberg::models::manifest();
        assert!(!entries.is_empty());

        let report = manifest_report(&entries);

        assert_eq!(
            report["models"],
            serde_json::to_value(xberg::models::manifest()).expect("registry serializes")
        );
        assert_eq!(report["model_count"], entries.len());
    }
}

#[cfg(all(test, feature = "reranker", feature = "transcription"))]
mod retrieval_warm_tests {
    use super::*;

    #[test]
    fn should_select_the_named_retrieval_and_whisper_models_into_the_named_cache() {
        let options = WarmOptions {
            reranker_model: Some("balanced".to_string()),
            whisper_model: Some("large_v3".to_string()),
            ..Default::default()
        };

        let warm = retrieval_warm_options(&options, Some(PathBuf::from("/hf"))).expect("known names");

        assert_eq!(warm.reranker_presets, ["balanced"]);
        assert_eq!(warm.whisper_models, [xberg::WhisperModel::LargeV3]);
        assert_eq!(warm.hf_cache_dir, Some(PathBuf::from("/hf")));
    }

    #[test]
    fn should_reject_an_unknown_whisper_model_as_a_usage_error() {
        let options = WarmOptions {
            whisper_model: Some("huge".to_string()),
            ..Default::default()
        };

        let error = retrieval_warm_options(&options, None).expect_err("unknown model");

        assert_eq!(
            error.to_string(),
            "Unknown Whisper model 'huge'. Available: tiny, base, small, medium, large_v3"
        );
        assert_eq!(crate::exit::exit_code(&error), crate::exit::CliExit::Usage);
    }
}

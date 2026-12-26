//! CLI input resolution and validation helpers.

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::path::PathBuf;
use xberg::service::remote::is_remote_uri;

use crate::commands::{
    BatchInputFormat, ExtractInputSource, load_batch_input_manifest, uri_to_local_path, validate_batch_paths,
    validate_file_exists,
};
use crate::exit::{CliError, CliExit, ExitWith};

/// Apply inline JSON or base64 JSON overrides to an extraction config. A `concurrency` section
/// is applied to `runtime`.
pub(crate) fn apply_json_overrides(
    config: &mut xberg::ExtractionConfig,
    runtime: &mut xberg::ConcurrencyConfig,
    config_json: Option<String>,
    config_json_base64: Option<String>,
) -> Result<()> {
    merge_json_overrides(config, runtime, config_json, config_json_base64).exit_with(CliExit::InvalidConfig)
}

fn merge_json_overrides(
    config: &mut xberg::ExtractionConfig,
    runtime: &mut xberg::ConcurrencyConfig,
    config_json: Option<String>,
    config_json_base64: Option<String>,
) -> Result<()> {
    if let Some(json_str) = config_json {
        let mut json_value: serde_json::Value =
            serde_json::from_str(&json_str).context("Failed to parse --config-json as JSON")?;
        merge_json_runtime(runtime, &mut json_value).context("Invalid concurrency section in --config-json")?;
        *config =
            merge_json_into_config(config, json_value).context("Failed to merge --config-json with file config")?;
    } else if let Some(base64_str) = config_json_base64 {
        let json_bytes = STANDARD
            .decode(&base64_str)
            .context("Failed to decode base64 in --config-json-base64")?;
        let json_str = String::from_utf8(json_bytes).context("Base64-decoded content is not valid UTF-8")?;
        let mut json_value: serde_json::Value =
            serde_json::from_str(&json_str).context("Failed to parse decoded --config-json-base64 as JSON")?;
        merge_json_runtime(runtime, &mut json_value).context("Invalid concurrency section in --config-json-base64")?;
        *config = merge_json_into_config(config, json_value)
            .context("Failed to merge --config-json-base64 with file config")?;
    }
    Ok(())
}

/// Take the `concurrency` section out of an inline config and lay it over `runtime`, field by
/// field; `null` clears the whole section.
fn merge_json_runtime(runtime: &mut xberg::ConcurrencyConfig, json_value: &mut serde_json::Value) -> Result<()> {
    let Some(section) = json_value
        .as_object_mut()
        .and_then(|object| object.remove("concurrency"))
    else {
        return Ok(());
    };
    *runtime = match section {
        serde_json::Value::Null => Default::default(),
        serde_json::Value::Object(fields) => {
            let mut merged = serde_json::to_value(&*runtime)?;
            if let Some(merged) = merged.as_object_mut() {
                merged.extend(fields);
            }
            serde_json::from_value(merged)?
        }
        other => serde_json::from_value(other)?,
    };
    Ok(())
}

/// The config `extract` and `batch` run with, in increasing precedence: caching on, the config file
/// (or the discovered one) and inline JSON, `XBERG_OCR_TESSDATA_MODEL`, then the CLI flags. Only that one
/// environment variable is read here; the other `XBERG_*` overrides stay specific to `serve`,
/// `mcp` and `doctor`. The second value is the process sizing those sources name.
pub(crate) fn extraction_config(
    config_path: Option<PathBuf>,
    discover: bool,
    config_json: Option<String>,
    config_json_base64: Option<String>,
    overrides: crate::commands::overrides::ExtractionOverrides,
) -> Result<(xberg::ExtractionConfig, xberg::ConcurrencyConfig)> {
    let (mut config, mut runtime) = crate::commands::load_config_with_runtime(config_path.clone(), discover)?;
    cache_unless_the_file_decides(&mut config, config_path, discover)?;
    apply_json_overrides(&mut config, &mut runtime, config_json, config_json_base64)?;
    config.apply_env_tessdata_model().exit_with(CliExit::InvalidConfig)?;
    overrides.apply_runtime(&mut runtime);
    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    let chunk_overlap = overrides.chunk_overlap;
    overrides.load_api_key_file()?.apply(&mut config);
    #[cfg(any(feature = "core-cli", feature = "analysis"))]
    crate::commands::overrides::check_chunk_overlap(chunk_overlap, &config).exit_with(CliExit::Usage)?;
    Ok((config, runtime))
}

/// The library caches nothing unless asked; `extract` and `batch` ask, unless the config file sets
/// `use_cache` itself.
fn cache_unless_the_file_decides(
    config: &mut xberg::ExtractionConfig,
    config_path: Option<PathBuf>,
    discover: bool,
) -> Result<()> {
    let path = match config_path {
        Some(path) => Some(path),
        None if discover => xberg::ExtractionConfig::discover_path().exit_with(CliExit::InvalidConfig)?,
        None => None,
    };
    let decided = match path {
        Some(path) => xberg::ExtractionConfig::file_sets_field(path, "use_cache").exit_with(CliExit::InvalidConfig)?,
        None => false,
    };
    if !decided {
        config.use_cache = true;
    }
    Ok(())
}

pub(crate) fn resolve_extract_input(
    uri: Option<String>,
    #[cfg(feature = "url-surface")] url: Option<String>,
    stdin: bool,
) -> Result<ExtractInputSource> {
    #[cfg(feature = "url-surface")]
    match (uri, url, stdin) {
        (Some(uri), None, false) => Ok(ExtractInputSource::Uri(uri)),
        (None, Some(url), false) => Ok(ExtractInputSource::Uri(url)),
        (None, None, true) => Ok(ExtractInputSource::Stdin),
        _ => Err(CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!("Provide exactly one extraction input: URI, --url, or --stdin."),
        )),
    }

    #[cfg(not(feature = "url-surface"))]
    match (uri, stdin) {
        (Some(uri), false) => Ok(ExtractInputSource::Uri(uri)),
        (None, true) => Ok(ExtractInputSource::Stdin),
        _ => Err(CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!("Provide exactly one extraction input: URI or --stdin."),
        )),
    }
}

pub(crate) fn validate_extract_input(input: &ExtractInputSource) -> Result<()> {
    match input {
        ExtractInputSource::Stdin => Ok(()),
        ExtractInputSource::Uri(uri) => {
            if is_remote_uri(uri) {
                #[cfg(feature = "url-surface")]
                return Ok(());
                #[cfg(not(feature = "url-surface"))]
                anyhow::bail!(
                    "HTTP(S) input requires the url-ingestion feature. Rebuild with --features url-ingestion"
                );
            }
            let path = uri_to_local_path(uri)?;
            validate_file_exists(&path)
        }
    }
}

pub(crate) fn resolve_batch_inputs(
    paths: Vec<PathBuf>,
    input: Option<PathBuf>,
    input_format: Option<BatchInputFormat>,
) -> Result<Vec<String>> {
    let mut uris: Vec<String> = paths
        .into_iter()
        .map(|path| path.to_string_lossy().to_string())
        .collect();

    if let Some(input_path) = input {
        let format = input_format.unwrap_or_else(|| infer_batch_input_format(&input_path));
        uris.extend(load_batch_input_manifest(&input_path, format)?);
    }

    if uris.is_empty() {
        return Err(CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!("No files provided for batch extraction. Provide paths or --input."),
        ));
    }

    Ok(uris)
}

pub(crate) fn validate_batch_input_uris(uris: &[String]) -> Result<()> {
    #[cfg(not(feature = "url-surface"))]
    if let Some(uri) = uris.iter().find(|uri| is_remote_uri(uri)) {
        anyhow::bail!(
            "HTTP(S) batch input '{uri}' requires the url-ingestion feature. Rebuild with --features url-ingestion"
        );
    }

    let local_paths: Vec<PathBuf> = uris
        .iter()
        .filter(|uri| !is_remote_uri(uri))
        .map(|uri| uri_to_local_path(uri))
        .collect::<Result<Vec<_>>>()?;
    if local_paths.is_empty() {
        return Ok(());
    }
    validate_batch_paths(&local_paths)
}

/// Merge a JSON value into an existing extraction config via field-by-field override.
fn merge_json_into_config(
    base_config: &xberg::ExtractionConfig,
    json_value: serde_json::Value,
) -> Result<xberg::ExtractionConfig> {
    let json_str = serde_json::to_string(&json_value).map_err(|e| anyhow::anyhow!("{}", e))?;
    xberg::core::config::merge::merge_config_json(base_config, &json_str).map_err(|e| anyhow::anyhow!("{}", e))
}

fn infer_batch_input_format(path: &std::path::Path) -> BatchInputFormat {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("jsonl") || ext.eq_ignore_ascii_case("ndjson") => BatchInputFormat::Jsonl,
        _ => BatchInputFormat::Json,
    }
}

//! Batch input manifest parsing and per-file extraction config resolution.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;
use xberg::{ExtractInput, ExtractInputWithOptions, FileExtractionConfig};

/// Batch input manifest format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum BatchInputFormat {
    /// JSON array, or object with an `inputs` array.
    Json,
    /// One JSON string/object per line.
    Jsonl,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum BatchManifest {
    Inputs { inputs: Vec<BatchManifestItem> },
    Array(Vec<BatchManifestItem>),
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum BatchManifestItem {
    Uri(String),
    Object {
        uri: Option<String>,
        url: Option<String>,
        path: Option<String>,
    },
}

pub fn load_batch_input_manifest(path: &Path, format: BatchInputFormat) -> Result<Vec<String>> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("Failed to read batch input manifest '{}'", path.display()))?;
    match format {
        BatchInputFormat::Json => parse_batch_json_manifest(&raw),
        BatchInputFormat::Jsonl => parse_batch_jsonl_manifest(&raw),
    }
}

fn parse_batch_json_manifest(raw: &str) -> Result<Vec<String>> {
    let manifest: BatchManifest = serde_json::from_str(raw).context("Failed to parse batch input manifest as JSON")?;
    let items = match manifest {
        BatchManifest::Inputs { inputs } | BatchManifest::Array(inputs) => inputs,
    };
    manifest_items_to_uris(items)
}

fn parse_batch_jsonl_manifest(raw: &str) -> Result<Vec<String>> {
    let mut items = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let item: BatchManifestItem = serde_json::from_str(trimmed)
            .with_context(|| format!("Failed to parse JSONL batch input on line {}", index + 1))?;
        items.push(item);
    }
    manifest_items_to_uris(items)
}

fn manifest_items_to_uris(items: Vec<BatchManifestItem>) -> Result<Vec<String>> {
    items
        .into_iter()
        .map(|item| match item {
            BatchManifestItem::Uri(uri) => Ok(uri),
            BatchManifestItem::Object { uri, url, path } => uri
                .or(url)
                .or(path)
                .ok_or_else(|| anyhow::anyhow!("Batch input object must include one of uri, url, or path")),
        })
        .collect()
}

pub(super) fn build_batch_inputs(
    uris: &[String],
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
) -> Result<Vec<ExtractInputWithOptions>> {
    uris.iter()
        .map(|uri| build_extract_input(uri, file_configs_map))
        .collect()
}

fn build_extract_input(
    uri: &str,
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
) -> Result<ExtractInputWithOptions> {
    let mut options = ExtractInputWithOptions::new(ExtractInput::from_uri(uri));
    if let Some(config) = file_configs_map.and_then(|map| map.get(uri)) {
        apply_file_config(&mut options, config.clone())
            .with_context(|| format!("Failed to parse file config for '{uri}'"))?;
    }
    Ok(options)
}

fn apply_file_config(options: &mut ExtractInputWithOptions, mut value: serde_json::Value) -> serde_json::Result<()> {
    if let Some(fields) = value.as_object_mut() {
        if let Some(layout) = fields.remove("use_layout_for_markdown") {
            options.use_layout_for_markdown = serde_json::from_value(layout)?;
        }
        if let Some(limit) = fields.remove("pdf_page_limit") {
            options.pdf_page_limit = serde_json::from_value(limit)?;
        }
    }
    options.input.config = Some(serde_json::from_value::<FileExtractionConfig>(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_batch_json_manifest_accepts_inputs_object() {
        let uris = parse_batch_json_manifest(r#"{"inputs":["a.txt",{"path":"b.txt"}]}"#).unwrap();
        assert_eq!(uris, vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn mixed_batch_accepts_per_file_layout_overrides() {
        let uris = ["a.pdf".into(), "b.pdf".into(), "c.pdf".into()];
        let overrides = std::collections::HashMap::from([
            (
                "a.pdf".into(),
                serde_json::json!({"use_layout_for_markdown": true, "pdf_page_limit": 1}),
            ),
            ("c.pdf".into(), serde_json::json!({"use_layout_for_markdown": false})),
        ]);

        let inputs = build_batch_inputs(&uris, Some(&overrides)).unwrap();
        assert_eq!(inputs[0].pdf_page_limit, Some(1));
        assert_eq!(inputs[1].pdf_page_limit, None);
        let overrides: Vec<_> = inputs.iter().map(|input| input.use_layout_for_markdown).collect();
        assert_eq!(overrides, [Some(true), None, Some(false)]);
    }

    #[test]
    fn parse_batch_jsonl_manifest_accepts_string_and_object_lines() {
        let uris = parse_batch_jsonl_manifest("\"a.txt\"\n{\"uri\":\"b.txt\"}\n").unwrap();
        assert_eq!(uris, vec!["a.txt", "b.txt"]);
    }
}

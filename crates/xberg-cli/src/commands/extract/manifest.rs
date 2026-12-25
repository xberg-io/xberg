//! Batch input manifest parsing and per-file extraction config resolution.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;
use xberg::core::config::merge::merge_file_override_json;
use xberg::{ExtractInput, ExtractionConfig, FileExtractionConfig};

use crate::commands::overrides::{apply_llm_api_key_to_file_config, shared_llm_api_key};
use crate::exit::{CliExit, ExitWith};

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
    base: &ExtractionConfig,
) -> Result<Vec<ExtractInput>> {
    uris.iter()
        .map(|uri| build_extract_input(uri, file_configs_map, base))
        .collect()
}

fn build_extract_input(
    uri: &str,
    file_configs_map: Option<&std::collections::HashMap<String, serde_json::Value>>,
    base: &ExtractionConfig,
) -> Result<ExtractInput> {
    let mut input = ExtractInput::from_uri(uri);
    if let Some(config) = file_configs_map.and_then(|map| map.get(uri)) {
        apply_file_config(&mut input, config.clone(), base)
            .with_context(|| format!("Failed to parse file config for '{uri}'"))
            .exit_with(CliExit::InvalidConfig)?;
    }
    Ok(input)
}

fn apply_file_config(input: &mut ExtractInput, mut value: serde_json::Value, base: &ExtractionConfig) -> Result<()> {
    if let Some(fields) = value.as_object_mut() {
        if let Some(layout) = fields.remove("use_layout_for_markdown") {
            input.use_layout_for_markdown = serde_json::from_value(layout)?;
        }
        if let Some(limit) = fields.remove("pdf_page_limit") {
            input.pdf_page_limit = serde_json::from_value(limit)?;
        }
    }
    let value = merge_file_override_json(base, value).map_err(|error| anyhow::anyhow!(error))?;
    let mut file_config = serde_json::from_value::<FileExtractionConfig>(value)?;
    if let Some(key) = shared_llm_api_key() {
        apply_llm_api_key_to_file_config(&mut file_config, key);
    }
    input.config = Some(file_config);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::commands::env_test;
    use crate::commands::overrides::ExtractionOverrides;

    const KEY_CHILD: &str = "commands::extract::manifest::tests::per_file_llm_key_child";

    #[test]
    fn a_per_file_llm_section_takes_the_shared_key() {
        env_test::run_child_test(KEY_CHILD, env_test::CASE, "key-file", |command| {
            command.env_remove("XBERG_LLM_API_KEY");
        });
    }

    #[test]
    #[ignore = "run with an isolated environment by its parent test"]
    fn per_file_llm_key_child() {
        if env_test::child_test_root(env_test::CASE).is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("key");
        std::fs::write(&key_file, "k-123\n").unwrap();
        let overrides = ExtractionOverrides {
            api_key_file: Some(key_file),
            ..Default::default()
        };
        let mut base = ExtractionConfig::default();
        overrides.load_api_key_file().unwrap().apply(&mut base);
        let llm = serde_json::json!({"model": "openai/gpt-4o-mini"});
        let own = serde_json::json!({"model": "openai/gpt-4o-mini", "api_key": "explicit"});
        let uris = ["a.txt".to_string(), "b.txt".to_string()];
        let file_configs = std::collections::HashMap::from([
            (
                "a.txt".to_string(),
                serde_json::json!({
                    "translation": {"target_lang": "de", "llm": llm},
                    "ocr": {"pipeline": {"stages": [{"backend": "vlm", "vlm_config": llm}]}}
                }),
            ),
            (
                "b.txt".to_string(),
                serde_json::json!({"translation": {"target_lang": "de", "llm": own}}),
            ),
        ]);

        let inputs = build_batch_inputs(&uris, Some(&file_configs), &base).unwrap();

        let configs: Vec<_> = inputs.iter().map(|input| input.config.as_ref().unwrap()).collect();
        let translation_keys: Vec<_> = configs
            .iter()
            .map(|config| config.translation.as_ref().unwrap().llm.api_key.as_deref())
            .collect();
        assert_eq!(translation_keys, [Some("k-123"), Some("explicit")]);
        let stages = &configs[0].ocr.as_ref().unwrap().pipeline.as_ref().unwrap().stages;
        let stage_key = stages[0].vlm_config.as_ref().and_then(|llm| llm.api_key.as_deref());
        assert_eq!(stage_key, Some("k-123"));
    }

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

        let inputs = build_batch_inputs(&uris, Some(&overrides), &ExtractionConfig::default()).unwrap();
        assert_eq!(inputs[0].pdf_page_limit, Some(1));
        assert_eq!(inputs[1].pdf_page_limit, None);
        let overrides: Vec<_> = inputs.iter().map(|input| input.use_layout_for_markdown).collect();
        assert_eq!(overrides, [Some(true), None, Some(false)]);
    }

    #[test]
    fn a_per_file_override_keeps_the_batch_section_fields_it_does_not_name() {
        let base: ExtractionConfig =
            serde_json::from_value(serde_json::json!({"chunking": {"max_size": 1024, "overlap": 100}})).unwrap();
        let uris = ["a.txt".to_string()];
        let overrides =
            std::collections::HashMap::from([("a.txt".to_string(), serde_json::json!({"chunking": {"overlap": 50}}))]);

        let inputs = build_batch_inputs(&uris, Some(&overrides), &base).unwrap();

        let chunking = inputs[0].config.as_ref().and_then(|config| config.chunking.as_ref());
        assert_eq!(chunking.map(|c| (c.max_size, c.overlap)), Some((1024, 50)));
    }

    #[test]
    fn parse_batch_jsonl_manifest_accepts_string_and_object_lines() {
        let uris = parse_batch_jsonl_manifest("\"a.txt\"\n{\"uri\":\"b.txt\"}\n").unwrap();
        assert_eq!(uris, vec!["a.txt", "b.txt"]);
    }
}

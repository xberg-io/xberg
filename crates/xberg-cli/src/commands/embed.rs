//! Embed command implementation.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::commands::overrides::{read_api_key_file, resolve_llm_api_key};
use crate::exit::{CliError, CliExit, ExitWith};
use crate::{WireFormat, style};

/// Provider selection and credentials for [`embed_command`], bundled so the command
/// function itself stays within the CLI's parameter-count limit.
pub struct EmbedProviderOptions {
    pub preset: String,
    pub provider: String,
    pub llm_model: Option<String>,
    pub llm_api_key_file: Option<PathBuf>,
    /// `None` keeps the library default; `0` disables the limit.
    pub timeout_secs: Option<u64>,
}

/// Validate that every input text is present and non-empty.
fn validate_texts(texts: &[String]) -> Result<()> {
    if texts.is_empty() {
        anyhow::bail!("No texts provided for embedding. Provide --text or pipe text via stdin.");
    }
    for (i, t) in texts.iter().enumerate() {
        if t.is_empty() {
            anyhow::bail!("Text at position {} is empty. All texts must be non-empty.", i + 1);
        }
    }
    Ok(())
}

/// Build the `llm` provider's embedding config from `--model` and `--api-key-file` or
/// `XBERG_LLM_API_KEY`.
fn resolve_llm_config(llm_model: Option<&str>, key_file: Option<&Path>) -> Result<(xberg::EmbeddingConfig, String)> {
    let model = llm_model.ok_or_else(|| {
        CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!(
                "--model is required when --provider is 'llm' (e.g., --model openai/text-embedding-3-small)"
            ),
        )
    })?;

    let file_key = key_file.map(read_api_key_file).transpose()?;
    let llm_config = xberg::LlmConfig {
        model: model.to_string(),
        api_key: resolve_llm_api_key(file_key.as_deref()),
        ..Default::default()
    };

    let config = xberg::EmbeddingConfig {
        model: xberg::EmbeddingModelType::Llm {
            llm: Box::new(llm_config),
        },
        show_download_progress: true,
        ..Default::default()
    };

    Ok((config, model.to_string()))
}

/// Build the `local` (ONNX preset) provider's embedding config from `--preset`.
fn resolve_local_config(preset: &str) -> Result<(xberg::EmbeddingConfig, String)> {
    let _preset_info = xberg::get_embedding_preset(preset)
        .with_context(|| {
            format!(
                "Unknown embedding preset '{}'. Available: {:?}",
                preset,
                xberg::list_embedding_presets()
            )
        })
        .exit_with(CliExit::Usage)?;

    let config = xberg::EmbeddingConfig {
        model: xberg::EmbeddingModelType::Preset {
            name: preset.to_string(),
        },
        show_download_progress: true,
        ..Default::default()
    };

    Ok((config, preset.to_string()))
}

/// Resolve `options` into an [`xberg::EmbeddingConfig`] plus a human-readable model label,
/// dispatching on `options.provider`.
fn resolve_embedding_config(options: &EmbedProviderOptions) -> Result<(xberg::EmbeddingConfig, String)> {
    let (mut config, model_label) = match options.provider.as_str() {
        "llm" => resolve_llm_config(options.llm_model.as_deref(), options.llm_api_key_file.as_deref()),
        "local" | "" => resolve_local_config(&options.preset),
        other => Err(CliError::tagged(
            CliExit::Usage,
            anyhow::anyhow!(
                "Unknown embedding provider '{}'. Valid providers: 'local' (default, ONNX) or 'llm' (liter-llm).",
                other
            ),
        )),
    }?;
    if let Some(timeout_secs) = options.timeout_secs {
        config.embed_timeout_secs = timeout_secs;
    }
    Ok((config, model_label))
}

/// Print the generated embeddings in the requested wire format.
#[expect(
    clippy::print_stdout,
    reason = "embedding vectors are the command's stdout result output"
)]
fn print_embeddings(format: WireFormat, embeddings: &[Vec<f32>], model_label: &str, text_count: usize) -> Result<()> {
    let dimensions = embeddings.first().map(|e| e.len()).unwrap_or(0);

    match format {
        WireFormat::Json => {
            let output = serde_json::json!({
                "embeddings": embeddings,
                "model": model_label,
                "dimensions": dimensions,
                "count": embeddings.len(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&output).context("Failed to serialize embeddings to JSON")?
            );
        }
        WireFormat::Toon => {
            let output = serde_json::json!({
                "embeddings": embeddings,
                "model": model_label,
                "dimensions": dimensions,
                "count": embeddings.len(),
            });
            println!(
                "{}",
                serde_toon::to_string(&output).context("Failed to serialize embeddings to TOON")?
            );
        }
        WireFormat::Text => {
            for (i, embedding) in embeddings.iter().enumerate() {
                if text_count > 1 {
                    println!("{}", style::dim(&format!("# text {}", i + 1)));
                }
                let values: Vec<String> = embedding.iter().map(|v| format!("{v}")).collect();
                println!("{}", values.join(","));
            }
        }
    }

    Ok(())
}

/// Execute the embed command: generate embeddings for input texts.
///
/// When `options.provider` is `"local"` (default), uses the ONNX preset model.
/// When `options.provider` is `"llm"`, uses liter-llm with the specified model and API key.
pub fn embed_command(texts: Vec<String>, options: EmbedProviderOptions, format: WireFormat) -> Result<()> {
    validate_texts(&texts)?;

    let (config, model_label) = resolve_embedding_config(&options)?;

    let embeddings =
        xberg::embed_texts(&texts, &config, xberg::EmbedRole::Raw).context("Failed to generate embeddings")?;

    print_embeddings(format, &embeddings, &model_label, texts.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::commands::env_test;

    const CHILD: &str = "commands::embed::tests::embed_llm_api_key_env_child";
    #[cfg(feature = "liter-llm")]
    const MISSING_KEY_CHILD: &str = "commands::embed::tests::embed_missing_llm_key_child";
    const ENV_TEST_VALUE: &str = "env-value";
    const LLM_API_KEY_VAR: &str = "XBERG_LLM_API_KEY";

    fn options(provider: &str, llm_api_key_file: Option<&Path>) -> EmbedProviderOptions {
        EmbedProviderOptions {
            preset: "balanced".to_string(),
            provider: provider.to_string(),
            llm_model: Some("openai/text-embedding-3-small".to_string()),
            llm_api_key_file: llm_api_key_file.map(Path::to_path_buf),
            timeout_secs: None,
        }
    }

    fn run_key_case(case: &str) {
        env_test::run_child_test(CHILD, env_test::CASE, case, |command| {
            command.env(LLM_API_KEY_VAR, ENV_TEST_VALUE);
        });
    }

    #[test]
    fn llm_provider_takes_the_api_key_from_the_environment() {
        run_key_case("env-only");
    }

    #[test]
    fn llm_provider_prefers_the_api_key_file_over_the_environment() {
        run_key_case("file-wins");
    }

    #[test]
    #[ignore = "run with an isolated environment by its parent test"]
    fn embed_llm_api_key_env_child() {
        let Some(case) = env_test::child_test_root(env_test::CASE) else {
            return;
        };
        let dir = tempfile::tempdir().expect("temp dir");
        let key_file = dir.path().join("key");
        std::fs::write(&key_file, "file-value\n").expect("write key file");
        let (file, expected_key) = match case.to_str().expect("non-UTF-8 case selector") {
            "env-only" => (None, ENV_TEST_VALUE),
            "file-wins" => (Some(key_file.as_path()), "file-value"),
            _ => panic!("unknown embed API key test case"),
        };

        let (config, _) = resolve_embedding_config(&options("llm", file)).expect("llm config");

        let xberg::EmbeddingModelType::Llm { llm } = config.model else {
            panic!("the llm provider must build an llm embedding model");
        };
        assert!(llm.api_key.as_deref() == Some(expected_key), "unexpected LLM API key");
    }

    #[cfg(feature = "liter-llm")]
    #[test]
    fn a_missing_llm_key_error_names_the_variable_and_the_key_file_flag() {
        env_test::run_child_test(MISSING_KEY_CHILD, env_test::CASE, "no-key", |command| {
            command.env_remove(LLM_API_KEY_VAR);
            command.env_remove("OPENAI_API_KEY");
        });
    }

    #[cfg(feature = "liter-llm")]
    #[test]
    #[ignore = "run with an isolated environment by its parent test"]
    fn embed_missing_llm_key_child() {
        if env_test::child_test_root(env_test::CASE).is_none() {
            return;
        }

        let error = embed_command(vec!["text".to_string()], options("llm", None), WireFormat::Json)
            .expect_err("no key is available");

        let chain = format!("{error:#}");
        for source in ["OPENAI_API_KEY", "XBERG_LLM_API_KEY", "--api-key-file"] {
            assert!(chain.contains(source), "{source} is missing from: {chain}");
        }
    }

    #[test]
    fn the_timeout_flag_sets_the_embedding_time_limit() {
        for provider in ["local", "llm"] {
            for (timeout_secs, expected) in [(None, 60), (Some(0), 0), (Some(900), 900)] {
                let mut options = options(provider, None);
                options.timeout_secs = timeout_secs;

                let (config, _) = resolve_embedding_config(&options).expect("config");

                assert_eq!(config.embed_timeout_secs, expected, "{provider} {timeout_secs:?}");
            }
        }
    }

    #[test]
    fn plugin_provider_is_rejected_as_unknown() {
        let error = resolve_embedding_config(&options("plugin", None))
            .map(|(_, label)| label)
            .expect_err("plugin is not a CLI provider");

        assert_eq!(
            error.to_string(),
            "Unknown embedding provider 'plugin'. Valid providers: 'local' (default, ONNX) or 'llm' (liter-llm)."
        );
    }
}

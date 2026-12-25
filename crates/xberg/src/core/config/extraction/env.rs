//! Environment variable override support for extraction configuration.
//!
//! This module provides functionality to apply environment variable overrides
//! to extraction configuration, allowing runtime configuration changes.

use crate::core::config_validation::{
    validate_chunking_params, validate_language_code, validate_ocr_backend, validate_token_reduction_level,
};
use crate::{Result, XbergError};

use super::super::formats::{OutputFormat, parse_serde_name};
use super::super::llm::LlmConfig;
#[cfg(feature = "chunking-tokenizers")]
use super::super::processing::ChunkSizing;
use super::super::processing::EmbeddingModelType;
use super::core::ExtractionConfig;

/// Report a variable that names a section the configuration does not have. The value is left
/// out because it may be a credential.
fn warn_missing_section(variable: &str, section: &str) {
    tracing::warn!(
        variable,
        section,
        "environment variable ignored: the configuration has no such section"
    );
}

impl ExtractionConfig {
    /// Apply environment variable overrides to configuration.
    ///
    /// Environment variables have the highest precedence and will override any values
    /// loaded from configuration files. This method supports the following environment variables:
    ///
    /// - `XBERG_OCR_LANGUAGE`: OCR language (ISO 639-1 or 639-3 code, e.g., "eng", "fra", "deu")
    /// - `XBERG_OCR_BACKEND`: OCR backend ("tesseract", "paddleocr", "paddle-ocr", or "vlm")
    /// - `XBERG_OCR_MODEL_VERSION`: PaddleOCR model generation ("pp-ocrv6" or "pp-ocrv5")
    /// - `XBERG_OCR_MODEL_TIER`: PaddleOCR model tier (e.g. "medium"/"small"/"tiny" for v6, "mobile"/"server" for v5)
    /// - `XBERG_OCR_TESSDATA_MODEL`: Tesseract model set ("fast" or "best"), applied to the
    ///   top-level `tessdata_model` so it never creates an `ocr` section; also applied on its own
    ///   by [`Self::apply_env_tessdata_model`]
    /// - `XBERG_CHUNKING_MAX_SIZE`: Maximum chunk size, `chunking.max_size` (positive integer)
    /// - `XBERG_CHUNKING_OVERLAP`: Overlap between chunks, `chunking.overlap` (non-negative integer)
    /// - `XBERG_CACHE_ENABLED`: Cache enabled flag ("true" or "false")
    /// - `XBERG_TOKEN_REDUCTION_MODE`: Token reduction mode ("off", "light", "moderate", "aggressive", or "maximum")
    /// - `XBERG_CHUNKING_TOKENIZER`: HuggingFace tokenizer model ID for token-based chunk sizing (requires `chunking-tokenizers` feature)
    /// - `XBERG_DISABLE_OCR`: Disable OCR entirely ("true" or "false")
    /// - `XBERG_STRICT_PARSE`: Fail instead of falling back to plain text when YAML/JSON/TOML/XML parsing fails ("true" or "false")
    /// - `XBERG_LLM_MODEL`: LLM model for structured extraction (e.g., "openai/gpt-4o")
    /// - `XBERG_LLM_API_KEY`: API key for the structured extraction LLM provider. Applied only
    ///   when structured extraction is already configured — a credential never enables it.
    /// - `XBERG_LLM_BASE_URL`: Custom base URL for the structured extraction LLM provider. Applied
    ///   only when structured extraction is already configured — an endpoint never enables it.
    /// - `XBERG_VLM_OCR_MODEL`: VLM model for vision-based OCR (e.g., "openai/gpt-4o")
    /// - `XBERG_VLM_EMBEDDING_MODEL`: LLM model for embedding generation (e.g., "openai/text-embedding-3-small")
    /// - `XBERG_EMBEDDING_PLUGIN_NAME`: Name of an in-process embedding backend registered via `plugins::register_embedding_backend`
    /// - `XBERG_MSG_FALLBACK_CODEPAGE`: (deferred) Windows codepage for MSG PT_STRING8 fallback
    /// - `XBERG_CSV_DELIMITER`: CSV/TSV field delimiter, exactly one ASCII character
    ///   (e.g. ",", ";", "\t", "|"). Overrides delimiter auto-detection.
    /// - `XBERG_CSV_COMMENT_PREFIXES`: comma-separated list of line prefixes marking a
    ///   CSV/TSV comment line to skip (e.g. "#,//")
    ///
    /// # Behavior
    ///
    /// - A variable never creates a section. When the section it sets a value in is absent (`ocr`,
    ///   `chunking`, `chunking.embedding`, `token_reduction`, `structured_extraction`, `csv`, and
    ///   for credentials `ocr.vlm_config`), it is ignored with one warning naming both
    /// - `XBERG_OCR_TESSDATA_MODEL`, `XBERG_CACHE_ENABLED`, `XBERG_OUTPUT_FORMAT`,
    ///   `XBERG_DISABLE_OCR` and `XBERG_STRICT_PARSE` set top-level values and always apply
    /// - Invalid values are errors whether or not their section exists, and the resulting
    ///   configuration is validated as a whole
    /// - Missing or unset environment variables are silently ignored
    ///
    /// # Example
    ///
    /// ```rust
    /// # use xberg::core::config::ExtractionConfig;
    /// # fn example() -> xberg::Result<()> {
    /// let mut config = ExtractionConfig::from_file("config.toml")?;
    /// // Set XBERG_OCR_LANGUAGE=fra before calling
    /// config.apply_env_overrides()?; // OCR language is now "fra"
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` if:
    /// - An environment variable contains an invalid value
    /// - A number cannot be parsed as the expected type
    /// - A boolean is not "true" or "false"
    /// - The configuration fails [`Self::validate`] once the overrides are applied
    pub fn apply_env_overrides(&mut self) -> Result<()> {
        self.apply_env_ocr_overrides()?;
        self.apply_env_paddle_ocr_overrides()?;
        self.apply_env_chunk_size_overrides()?;
        self.apply_env_chunk_overlap_overrides()?;
        self.apply_env_output_overrides()?;
        #[cfg(feature = "chunking-tokenizers")]
        self.apply_env_tokenizer_overrides()?;
        self.apply_env_parse_flags_overrides()?;
        self.apply_env_structured_model_overrides()?;
        self.apply_env_vlm_ocr_model_overrides()?;
        self.apply_env_llm_credentials_overrides()?;
        self.apply_env_vlm_embedding_overrides()?;
        self.apply_env_embedding_plugin_overrides()?;
        self.apply_env_csv_overrides()?;
        self.validate()
    }

    fn apply_env_ocr_overrides(&mut self) -> Result<()> {
        if let Ok(lang) = std::env::var("XBERG_OCR_LANGUAGE") {
            validate_language_code(&lang)?;
            match self.ocr.as_mut() {
                Some(ocr) => ocr.language = vec![lang],
                None => warn_missing_section("XBERG_OCR_LANGUAGE", "ocr"),
            }
        }

        if let Ok(backend) = std::env::var("XBERG_OCR_BACKEND") {
            validate_ocr_backend(&backend)?;
            match self.ocr.as_mut() {
                Some(ocr) => ocr.backend = backend,
                None => warn_missing_section("XBERG_OCR_BACKEND", "ocr"),
            }
        }

        self.apply_env_tessdata_model()
    }

    /// Apply only `XBERG_OCR_TESSDATA_MODEL`, the one override the CLI's `extract` and `batch`
    /// commands read (every other override is applied by [`Self::apply_env_overrides`] for
    /// `serve`, `mcp` and `doctor`).
    ///
    /// The value sets the top-level `tessdata_model`, so it reaches every OCR the extraction
    /// performs without creating an `ocr` section, and clears an `ocr` section's own set so the
    /// environment wins over the config file. Unset is a no-op.
    ///
    /// # Errors
    ///
    /// Returns `XbergError::Validation` when the value is not `fast` or `best`.
    #[cfg_attr(alef, alef(skip))]
    pub fn apply_env_tessdata_model(&mut self) -> Result<()> {
        let Ok(value) = std::env::var("XBERG_OCR_TESSDATA_MODEL") else {
            return Ok(());
        };
        let model = value.parse().map_err(|_| XbergError::Validation {
            message: format!("Invalid value for XBERG_OCR_TESSDATA_MODEL: '{value}'. Must be 'fast' or 'best'."),
            source: None,
        })?;
        self.tessdata_model = Some(model);
        if let Some(ocr) = self.ocr.as_mut() {
            ocr.tessdata_model = None;
        }
        Ok(())
    }

    fn apply_env_paddle_ocr_overrides(&mut self) -> Result<()> {
        let version = std::env::var("XBERG_OCR_MODEL_VERSION").ok();
        let tier = std::env::var("XBERG_OCR_MODEL_TIER").ok();
        if version.is_none() && tier.is_none() {
            return Ok(());
        }
        let Some(ocr) = self.ocr.as_mut() else {
            if version.is_some() {
                warn_missing_section("XBERG_OCR_MODEL_VERSION", "ocr");
            }
            if tier.is_some() {
                warn_missing_section("XBERG_OCR_MODEL_TIER", "ocr");
            }
            return Ok(());
        };
        let paddle = ocr.paddle_ocr_settings.get_or_insert_default();
        if let Some(version) = version {
            paddle.model_version = version;
        }
        if let Some(tier) = tier {
            paddle.model_tier = tier;
        }
        Ok(())
    }

    fn apply_env_chunk_size_overrides(&mut self) -> Result<()> {
        if let Ok(max_size_str) = std::env::var("XBERG_CHUNKING_MAX_SIZE") {
            let max_size: usize = max_size_str.parse().map_err(|_| XbergError::Validation {
                message: format!(
                    "Invalid value for XBERG_CHUNKING_MAX_SIZE: '{}'. Must be a positive integer.",
                    max_size_str
                ),
                source: None,
            })?;

            if max_size == 0 {
                return Err(XbergError::Validation {
                    message: "XBERG_CHUNKING_MAX_SIZE must be greater than 0".to_string(),
                    source: None,
                });
            }

            match self.chunking.as_mut() {
                Some(chunking) => {
                    validate_chunking_params(max_size, chunking.overlap)?;
                    chunking.max_size = max_size;
                }
                None => warn_missing_section("XBERG_CHUNKING_MAX_SIZE", "chunking"),
            }
        }
        Ok(())
    }

    fn apply_env_chunk_overlap_overrides(&mut self) -> Result<()> {
        if let Ok(overlap_str) = std::env::var("XBERG_CHUNKING_OVERLAP") {
            let overlap: usize = overlap_str.parse().map_err(|_| XbergError::Validation {
                message: format!(
                    "Invalid value for XBERG_CHUNKING_OVERLAP: '{}'. Must be a non-negative integer.",
                    overlap_str
                ),
                source: None,
            })?;

            match self.chunking.as_mut() {
                Some(chunking) => {
                    validate_chunking_params(chunking.max_size, overlap)?;
                    chunking.overlap = overlap;
                }
                None => warn_missing_section("XBERG_CHUNKING_OVERLAP", "chunking"),
            }
        }
        Ok(())
    }

    fn apply_env_output_overrides(&mut self) -> Result<()> {
        if let Ok(cache_str) = std::env::var("XBERG_CACHE_ENABLED") {
            let cache_enabled = match cache_str.to_lowercase().as_str() {
                "true" => true,
                "false" => false,
                _ => {
                    return Err(XbergError::Validation {
                        message: format!(
                            "Invalid value for XBERG_CACHE_ENABLED: '{}'. Must be 'true' or 'false'.",
                            cache_str
                        ),
                        source: None,
                    });
                }
            };
            self.use_cache = cache_enabled;
        }

        if let Ok(mode) = std::env::var("XBERG_TOKEN_REDUCTION_MODE") {
            validate_token_reduction_level(&mode)?;
            match self.token_reduction.as_mut() {
                Some(token_reduction) => token_reduction.mode = mode.as_str().into(),
                None => warn_missing_section("XBERG_TOKEN_REDUCTION_MODE", "token_reduction"),
            }
        }

        if let Ok(val) = std::env::var("XBERG_OUTPUT_FORMAT") {
            let format: OutputFormat = val.parse()?;
            // A miscased built-in name parses as a custom renderer and would yield plain output. ~keep
            if matches!(format, OutputFormat::Custom(_)) {
                let lower = val.to_lowercase();
                let builtin: OutputFormat = parse_serde_name(&lower, || format!("invalid output format `{lower}`"))?;
                if !matches!(builtin, OutputFormat::Custom(_)) {
                    return Err(XbergError::Validation {
                        message: format!(
                            "Invalid value for XBERG_OUTPUT_FORMAT: '{val}'. Format names are case-sensitive; use '{lower}'."
                        ),
                        source: None,
                    });
                }
            }
            self.output_format = format;
        }
        Ok(())
    }

    #[cfg(feature = "chunking-tokenizers")]
    fn apply_env_tokenizer_overrides(&mut self) -> Result<()> {
        if let Ok(model) = std::env::var("XBERG_CHUNKING_TOKENIZER") {
            if model.is_empty() {
                return Err(XbergError::Validation {
                    message: "XBERG_CHUNKING_TOKENIZER must not be empty".to_string(),
                    source: None,
                });
            }

            match self.chunking.as_mut() {
                Some(chunking) => chunking.sizing = ChunkSizing::Tokenizer { model, cache_dir: None },
                None => warn_missing_section("XBERG_CHUNKING_TOKENIZER", "chunking"),
            }
        }
        Ok(())
    }

    fn apply_env_parse_flags_overrides(&mut self) -> Result<()> {
        if let Ok(val) = std::env::var("XBERG_DISABLE_OCR") {
            let disable = match val.to_lowercase().as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    return Err(XbergError::Validation {
                        message: format!(
                            "Invalid value for XBERG_DISABLE_OCR: '{}'. Must be 'true' or 'false'.",
                            val
                        ),
                        source: None,
                    });
                }
            };
            let mut switches = self.ocr_switches();
            switches.disable_ocr = disable;
            self.set_ocr_switches(switches);
        }

        if let Ok(val) = std::env::var("XBERG_STRICT_PARSE") {
            self.strict_parse = match val.to_lowercase().as_str() {
                "true" | "1" => true,
                "false" | "0" => false,
                _ => {
                    return Err(XbergError::Validation {
                        message: format!(
                            "Invalid value for XBERG_STRICT_PARSE: '{}'. Must be 'true' or 'false'.",
                            val
                        ),
                        source: None,
                    });
                }
            };
        }
        Ok(())
    }

    fn apply_env_structured_model_overrides(&mut self) -> Result<()> {
        if let Ok(value) = std::env::var("XBERG_LLM_MODEL") {
            if value.is_empty() {
                return Err(XbergError::Validation {
                    message: "XBERG_LLM_MODEL must not be empty".to_string(),
                    source: None,
                });
            }
            match self.structured_extraction.as_mut() {
                Some(config) => config.llm.model = value,
                None => warn_missing_section("XBERG_LLM_MODEL", "structured_extraction"),
            }
        }
        Ok(())
    }

    fn apply_env_vlm_ocr_model_overrides(&mut self) -> Result<()> {
        if let Ok(value) = std::env::var("XBERG_VLM_OCR_MODEL") {
            if value.is_empty() {
                return Err(XbergError::Validation {
                    message: "XBERG_VLM_OCR_MODEL must not be empty".to_string(),
                    source: None,
                });
            }
            let Some(ocr) = self.ocr.as_mut() else {
                warn_missing_section("XBERG_VLM_OCR_MODEL", "ocr");
                return Ok(());
            };
            match ocr.vlm_config.as_mut() {
                Some(vlm) => vlm.model = value,
                None => {
                    ocr.vlm_config = Some(LlmConfig {
                        model: value,
                        ..Default::default()
                    });
                }
            }
        }
        Ok(())
    }

    // Runs after the VLM model override so a newly created VLM config receives credentials (#1339). ~keep
    fn apply_env_llm_credentials_overrides(&mut self) -> Result<()> {
        if let Ok(value) = std::env::var("XBERG_LLM_API_KEY") {
            self.apply_env_llm_credential("XBERG_LLM_API_KEY", value, |llm, value| llm.api_key = Some(value))?;
        }
        if let Ok(value) = std::env::var("XBERG_LLM_BASE_URL") {
            self.apply_env_llm_credential("XBERG_LLM_BASE_URL", value, |llm, value| llm.base_url = Some(value))?;
        }
        Ok(())
    }

    // Credentials configure an existing LLM stage and never enable one (#1421). ~keep
    fn apply_env_llm_credential(
        &mut self,
        variable: &str,
        value: String,
        set: fn(&mut LlmConfig, String),
    ) -> Result<()> {
        if value.is_empty() {
            return Err(XbergError::Validation {
                message: format!("{variable} must not be empty"),
                source: None,
            });
        }
        let structured = self.structured_extraction.as_mut().map(|config| &mut config.llm);
        let vlm = self.ocr.as_mut().and_then(|ocr| ocr.vlm_config.as_mut());
        if structured.is_none() && vlm.is_none() {
            warn_missing_section(variable, "structured_extraction or ocr.vlm_config");
        }
        for llm in structured.into_iter().chain(vlm) {
            set(llm, value.clone());
        }
        Ok(())
    }

    fn apply_env_vlm_embedding_overrides(&mut self) -> Result<()> {
        if let Ok(value) = std::env::var("XBERG_VLM_EMBEDDING_MODEL") {
            if value.is_empty() {
                return Err(XbergError::Validation {
                    message: "XBERG_VLM_EMBEDDING_MODEL must not be empty".to_string(),
                    source: None,
                });
            }
            let Some(embedding) = self.chunking.as_mut().and_then(|chunking| chunking.embedding.as_mut()) else {
                warn_missing_section("XBERG_VLM_EMBEDDING_MODEL", "chunking.embedding");
                return Ok(());
            };
            match &mut embedding.model {
                EmbeddingModelType::Llm { llm } => llm.model = value,
                model => {
                    *model = EmbeddingModelType::Llm {
                        llm: Box::new(LlmConfig {
                            model: value,
                            ..Default::default()
                        }),
                    };
                }
            }
        }
        Ok(())
    }

    fn apply_env_embedding_plugin_overrides(&mut self) -> Result<()> {
        let plugin_name = std::env::var("XBERG_EMBEDDING_PLUGIN_NAME").ok();
        if plugin_name.is_some() && std::env::var("XBERG_VLM_EMBEDDING_MODEL").is_ok() {
            return Err(XbergError::Validation {
                message:
                    "XBERG_EMBEDDING_PLUGIN_NAME and XBERG_VLM_EMBEDDING_MODEL are mutually exclusive — set one or the other, not both."
                        .to_string(),
                source: None,
            });
        }
        if let Some(value) = plugin_name {
            if value.is_empty() {
                return Err(XbergError::Validation {
                    message: "XBERG_EMBEDDING_PLUGIN_NAME must not be empty".to_string(),
                    source: None,
                });
            }
            match self.chunking.as_mut().and_then(|chunking| chunking.embedding.as_mut()) {
                Some(embedding) => embedding.model = EmbeddingModelType::Plugin { name: value },
                None => warn_missing_section("XBERG_EMBEDDING_PLUGIN_NAME", "chunking.embedding"),
            }
        }
        Ok(())
    }

    fn apply_env_csv_overrides(&mut self) -> Result<()> {
        if let Ok(value) = std::env::var("XBERG_CSV_DELIMITER") {
            crate::core::config_validation::validate_csv_delimiter(&value)?;
            match self.csv.as_mut() {
                Some(csv) => csv.delimiter = Some(value),
                None => warn_missing_section("XBERG_CSV_DELIMITER", "csv"),
            }
        }

        if let Ok(value) = std::env::var("XBERG_CSV_COMMENT_PREFIXES") {
            let prefixes: Vec<String> = value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            if prefixes.is_empty() {
                return Err(XbergError::Validation {
                    message: "XBERG_CSV_COMMENT_PREFIXES must contain at least one non-empty prefix".to_string(),
                    source: None,
                });
            }
            match self.csv.as_mut() {
                Some(csv) => csv.comment_prefixes = prefixes,
                None => warn_missing_section("XBERG_CSV_COMMENT_PREFIXES", "csv"),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "env_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "env_lint_tests.rs"]
mod lint_tests;

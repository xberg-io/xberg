//! Configuration for Temporal cluster connections, task queues, and S3/MinIO storage.

use std::collections::HashMap;
use std::env;

use serde::{Deserialize, Serialize};

use crate::error::{TemporalPipelineError, TemporalResult};

/// Read a `.env` file (walking from the current working directory up through parent
/// directories, matching standard dotenv discovery) without mutating process environment
/// variables (preserving `#![deny(unsafe_code)]` under Rust 2024).
pub(crate) fn load_dotenv_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let contents = env::current_dir().ok().and_then(|start| {
        let mut dir = Some(start.as_path());
        while let Some(d) = dir {
            let candidate = d.join(".env");
            if let Ok(text) = std::fs::read_to_string(&candidate) {
                return Some(text);
            }
            dir = d.parent();
        }
        None
    });
    let Some(contents) = contents else {
        return map;
    };
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let trimmed = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let key = k.trim();
            let mut val = v.trim();
            if ((val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\'')))
                && val.len() >= 2
            {
                val = &val[1..val.len() - 1];
            }
            if !key.is_empty() {
                map.insert(key.to_string(), val.to_string());
            }
        }
    }
    map
}

pub(crate) fn env_var(key: &str, dotenv: &HashMap<String, String>) -> Option<String> {
    env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| dotenv.get(key).cloned().filter(|v| !v.trim().is_empty()))
}

/// Default Temporal server address.
pub const DEFAULT_TEMPORAL_ADDRESS: &str = "http://localhost:7233";
/// Default Temporal namespace.
pub const DEFAULT_TEMPORAL_NAMESPACE: &str = "default";
/// Default CPU task queue (ingest/plan, native extraction, post-processing/redaction/rendering).
pub const DEFAULT_CPU_QUEUE: &str = "xberg-cpu";
/// Default OCR / GPU / ML task queue (PDF/image OCR, layout detection, Candle VLM, transcription).
pub const DEFAULT_OCR_QUEUE: &str = "xberg-ocr";
/// Default LLM I/O task queue (`liter-llm` structured extraction, VLM escalation).
pub const DEFAULT_LLM_QUEUE: &str = "xberg-llm";
/// Default embedding / reranking task queue.
pub const DEFAULT_EMBED_QUEUE: &str = "xberg-embed";

/// Named task queues used by the Temporal extraction workflow to route
/// activities to appropriately scaled worker pools.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskQueueConfig {
    /// Queue for workflows, ingest/plan, native CPU extraction, and post-processing/redaction.
    pub cpu: String,
    /// Queue for heavy OCR, layout detection, Candle VLM, and audio/video transcription.
    pub ocr: String,
    /// Queue for external LLM calls (`liter-llm` structured extraction).
    pub llm: String,
    /// Queue for chunk embedding, sparse/late-interaction vectors, and reranking.
    pub embed: String,
}

impl Default for TaskQueueConfig {
    fn default() -> Self {
        Self {
            cpu: DEFAULT_CPU_QUEUE.to_string(),
            ocr: DEFAULT_OCR_QUEUE.to_string(),
            llm: DEFAULT_LLM_QUEUE.to_string(),
            embed: DEFAULT_EMBED_QUEUE.to_string(),
        }
    }
}

impl TaskQueueConfig {
    /// Load queue names from environment variables (or `.env`), falling back to defaults.
    pub fn from_env() -> Self {
        let dotenv = load_dotenv_map();
        Self {
            cpu: env_var("XBERG_TEMPORAL_CPU_QUEUE", &dotenv).unwrap_or_else(|| DEFAULT_CPU_QUEUE.to_string()),
            ocr: env_var("XBERG_TEMPORAL_OCR_QUEUE", &dotenv).unwrap_or_else(|| DEFAULT_OCR_QUEUE.to_string()),
            llm: env_var("XBERG_TEMPORAL_LLM_QUEUE", &dotenv).unwrap_or_else(|| DEFAULT_LLM_QUEUE.to_string()),
            embed: env_var("XBERG_TEMPORAL_EMBED_QUEUE", &dotenv).unwrap_or_else(|| DEFAULT_EMBED_QUEUE.to_string()),
        }
    }

    /// Return all unique queue names in deterministic order.
    pub fn all_queues(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(4);
        for q in [&self.cpu, &self.ocr, &self.llm, &self.embed] {
            if !out.contains(q) {
                out.push(q.clone());
            }
        }
        out
    }

    /// Resolve a CLI/env queue selector (`"all"` or comma-separated aliases/names such as
    /// `"cpu,ocr"` or `"xberg-cpu,xberg-llm"`).
    pub fn resolve_worker_queues(&self, selector: &str) -> Vec<String> {
        let trimmed = selector.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
            return self.all_queues();
        }
        let mut out = Vec::new();
        for part in trimmed.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let resolved = match part.to_ascii_lowercase().as_str() {
                "cpu" => self.cpu.clone(),
                "ocr" | "gpu" | "ml" => self.ocr.clone(),
                "llm" => self.llm.clone(),
                "embed" | "embeddings" => self.embed.clone(),
                _ => part.to_string(),
            };
            if !out.contains(&resolved) {
                out.push(resolved);
            }
        }
        if out.is_empty() {
            self.all_queues()
        } else {
            out
        }
    }
}

/// Temporal server connection configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemporalConfig {
    /// Temporal gRPC endpoint URL (e.g. `http://localhost:7233` or `https://...`).
    pub address: String,
    /// Temporal namespace (e.g. `default`).
    pub namespace: String,
    /// Whether TLS should be enabled for the gRPC connection.
    pub tls_enabled: bool,
    /// Optional API key for Temporal Cloud / authenticated clusters.
    pub api_key: Option<String>,
    /// Task queue names for routing workflow and activity execution.
    pub queues: TaskQueueConfig,
}

impl Default for TemporalConfig {
    fn default() -> Self {
        Self {
            address: DEFAULT_TEMPORAL_ADDRESS.to_string(),
            namespace: DEFAULT_TEMPORAL_NAMESPACE.to_string(),
            tls_enabled: false,
            api_key: None,
            queues: TaskQueueConfig::default(),
        }
    }
}

impl TemporalConfig {
    /// Load Temporal configuration from environment variables (or `.env`).
    pub fn from_env() -> TemporalResult<Self> {
        let dotenv = load_dotenv_map();
        let address = env_var("TEMPORAL_ADDRESS", &dotenv).unwrap_or_else(|| DEFAULT_TEMPORAL_ADDRESS.to_string());
        let namespace =
            env_var("TEMPORAL_NAMESPACE", &dotenv).unwrap_or_else(|| DEFAULT_TEMPORAL_NAMESPACE.to_string());
        let tls_enabled = env_var("TEMPORAL_TLS_ENABLED", &dotenv)
            .map(|v| parse_bool(&v))
            .unwrap_or_else(|| address.starts_with("https://"));
        let api_key = env_var("TEMPORAL_API_KEY", &dotenv);

        Ok(Self {
            address,
            namespace,
            tls_enabled,
            api_key,
            queues: TaskQueueConfig::from_env(),
        })
    }
}

/// S3 / MinIO object-storage configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageConfig {
    /// Optional custom S3 endpoint URL (required for MinIO, e.g. `http://localhost:9000`).
    pub endpoint: Option<String>,
    /// Target S3 bucket name.
    pub bucket: String,
    /// AWS/MinIO region name.
    pub region: String,
    /// Access key ID (falls back to AWS_ACCESS_KEY_ID / ambient credentials if unset).
    pub access_key_id: Option<String>,
    /// Secret access key (falls back to AWS_SECRET_ACCESS_KEY / ambient credentials if unset).
    pub secret_access_key: Option<String>,
    /// Allow plain HTTP (typical for local/LAN MinIO).
    pub allow_http: bool,
    /// Optional key prefix prepended to all managed object keys.
    pub prefix: Option<String>,
}

impl StorageConfig {
    /// Load S3/MinIO storage configuration from environment variables (or `.env`).
    pub fn from_env() -> TemporalResult<Self> {
        let dotenv = load_dotenv_map();
        let bucket = env_var("S3_BUCKET", &dotenv)
            .or_else(|| env_var("AWS_S3_BUCKET", &dotenv))
            .ok_or_else(|| {
                TemporalPipelineError::Config(
                    "S3_BUCKET environment variable is required for S3/MinIO storage".to_string(),
                )
            })?;

        let endpoint = env_var("S3_ENDPOINT", &dotenv).or_else(|| env_var("AWS_ENDPOINT_URL", &dotenv));
        let region = env_var("S3_REGION", &dotenv)
            .or_else(|| env_var("AWS_REGION", &dotenv))
            .or_else(|| env_var("AWS_DEFAULT_REGION", &dotenv))
            .unwrap_or_else(|| "us-east-1".to_string());
        let access_key_id = env_var("S3_ACCESS_KEY_ID", &dotenv).or_else(|| env_var("AWS_ACCESS_KEY_ID", &dotenv));
        let secret_access_key =
            env_var("S3_SECRET_ACCESS_KEY", &dotenv).or_else(|| env_var("AWS_SECRET_ACCESS_KEY", &dotenv));
        let allow_http = env_var("S3_ALLOW_HTTP", &dotenv)
            .map(|v| parse_bool(&v))
            .unwrap_or_else(|| {
                endpoint
                    .as_deref()
                    .is_some_and(|ep| ep.starts_with("http://"))
            });
        let prefix = env_var("S3_PREFIX", &dotenv)
            .map(|p| p.trim_matches('/').to_string())
            .filter(|p| !p.is_empty());

        Ok(Self {
            endpoint,
            bucket,
            region,
            access_key_id,
            secret_access_key,
            allow_http,
            prefix,
        })
    }
}

/// Combined Temporal + S3/MinIO runtime configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeConfig {
    /// Temporal server & queue settings.
    pub temporal: TemporalConfig,
    /// S3/MinIO object store settings.
    pub storage: StorageConfig,
}

impl RuntimeConfig {
    /// Load full runtime configuration from environment variables.
    pub fn from_env() -> TemporalResult<Self> {
        Ok(Self {
            temporal: TemporalConfig::from_env()?,
            storage: StorageConfig::from_env()?,
        })
    }
}

fn parse_bool(value: &str) -> bool {
    matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_worker_queues_aliases_and_all() {
        let cfg = TaskQueueConfig::default();
        assert_eq!(
            cfg.resolve_worker_queues("all"),
            vec!["xberg-cpu", "xberg-ocr", "xberg-llm", "xberg-embed"]
        );
        assert_eq!(cfg.resolve_worker_queues("cpu,ocr"), vec!["xberg-cpu", "xberg-ocr"]);
        assert_eq!(
            cfg.resolve_worker_queues("gpu,llm,custom-q,cpu"),
            vec!["xberg-ocr", "xberg-llm", "custom-q", "xberg-cpu"]
        );
    }
}

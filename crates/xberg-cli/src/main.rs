// stdout is this binary's output contract, but per the org logging policy each
// result-output site opts in explicitly via `#[expect(clippy::print_stdout)]`;
// diagnostics must go through `tracing`, so both raw print macros are denied. ~keep
#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]
#![cfg_attr(test, allow(clippy::print_stderr, clippy::print_stdout))]
//! Xberg CLI - Command-line interface for document intelligence.
//!
//! This binary provides a command-line interface to the Xberg document intelligence
//! library, supporting document extraction, MIME type detection, caching, and batch operations.
//!
//! # Architecture
//!
//! The CLI is built using `clap` for argument parsing and provides five main commands:
//! - `extract`: Extract text/data from a single document
//! - `batch`: Process multiple documents in parallel
//! - `detect`: Identify MIME type of a file
//! - `cache`: Manage cache (clear, stats)
//! - `serve`: Start API server (requires `api` feature)
//! - `version`: Show version information
//!
//! # Configuration
//!
//! The CLI supports configuration files in TOML, YAML, or JSON formats:
//! - Explicit: `--config path/to/config.toml`
//! - Auto-discovery: Searches for `xberg.{toml,yaml,yml,json}` in the current directory and its
//!   parents, up to the repository root or home directory, then the user config directory
//! - Inline JSON: `--config-json '{"ocr": {"backend": "tesseract"}}'`
//! - Command-line flags override config file settings
//!
//! Configuration precedence of `extract` and `batch` (highest to lowest):
//! 1. Individual CLI flags (--content-format, --ocr, etc.)
//! 2. XBERG_OCR_TESSDATA_MODEL, the only variable that overrides the config here
//!    (XBERG_LLM_API_KEY fills an API key nothing else set)
//! 3. Inline JSON config (--config-json or --config-json-base64)
//! 4. Config file (--config path.toml, or the discovered xberg.toml/yaml/yml/json)
//! 5. Default values
//!
//! `serve` and `mcp` apply the XBERG_* variables over the config file; see their help.
//!
//! # Exit Codes
//!
//! - 0: Success
//! - 1: Extraction or other failure
//! - 2: Usage error
//! - 3: Batch with some inputs failed
//! - 4: Missing dependency or model
//! - 5: Invalid configuration
//!
//! # Examples
//!
//! ```bash
//! # Extract text from a PDF
//! xberg extract document.pdf
//!
//! # Extract with OCR enabled
//! xberg extract scanned.pdf --ocr
//!
//! # Extract with inline JSON config
//! xberg extract doc.pdf --config-json '{"ocr":{"backend":"tesseract"}}'
//!
//! # Batch processing, writing one Markdown file per input
//! xberg batch *.pdf --content-format markdown --output-dir out
//!
//! # Detect MIME type
//! xberg detect unknown-file.bin
//! ```

#![deny(unsafe_code)]

mod commands;
mod exit;
mod input;
#[cfg(any(target_os = "macos", test))]
mod large_blocks;
mod logging;
mod output;
mod peak_memory;
mod style;

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser, Subcommand};
#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "paddle-ocr",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
use commands::cache::WarmOptions;
use commands::configure_process_runtime;
#[cfg(feature = "embeddings")]
use commands::embed_command;
#[cfg(any(feature = "core-cli", all(test, feature = "ocr-surface")))]
use commands::load_config;
use commands::overrides::ExtractionOverrides;
#[cfg(all(
    unix,
    any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "paddle-ocr",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )
))]
use commands::seal_model_store_command;
#[cfg(all(feature = "paddle-ocr", feature = "sceptre-ocr"))]
use commands::seed_classic_ocr_command;
#[cfg(feature = "api")]
use commands::serve_command;
#[cfg(any(
    feature = "embeddings",
    feature = "layout-detection",
    feature = "paddle-ocr",
    feature = "tree-sitter",
    feature = "ner-onnx",
    feature = "classification-onnx",
    feature = "captioning-onnx",
    feature = "reranker",
    feature = "sparse-embeddings",
    feature = "late-interaction",
    feature = "transcription"
))]
use commands::warm_command;
use commands::{
    BatchInputFormat, batch_command, clear_command, compiled_in_formats, doctor_command, extension_label,
    extract_command, manifest_command, stats_command, validate_file_exists, validate_output_dir,
};
#[cfg(feature = "tree-sitter")]
use commands::{cache_dir_command, clean_command, download_command, list_command};
#[cfg(feature = "core-cli")]
use commands::{chunk_command, validate_chunk_params};
#[cfg(feature = "mcp")]
use commands::{mcp_command, resolve_mcp_settings};
use exit::{CliExit, ExitWith};
use input::{
    extraction_config, resolve_batch_inputs, resolve_extract_input, validate_batch_input_uris, validate_extract_input,
};
use serde_json::json;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Instant;
use tracing_subscriber::util::SubscriberInitExt as _;
use xberg::service::file_mime::detect_file_mime_type;
use xberg::{OutputFormat as ContentOutputFormat, SecurityLimits};

#[cfg(all(feature = "mimalloc", target_os = "linux", target_env = "musl"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(target_os = "macos")]
#[global_allocator]
static GLOBAL_ALLOCATOR: large_blocks::MappedLargeBlocks = large_blocks::MappedLargeBlocks;

fn version_json() -> serde_json::Value {
    json!({
        "name": env!("CARGO_PKG_NAME"),
        "version": env!("CARGO_PKG_VERSION"),
        "build_id": xberg::embedded_build_id(),
    })
}

/// Xberg document intelligence CLI
#[derive(Parser)]
#[command(name = "xberg")]
#[command(version, about, long_about = None)]
struct Cli {
    /// Set log level (trace, debug, info, warn, error). Overrides RUST_LOG env var.
    #[arg(long, global = true)]
    log_level: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Extract text from a document
    Extract {
        /// URI to the document. Local paths and file:// URIs are supported in this checkout.
        #[cfg_attr(
            feature = "url-surface",
            arg(value_name = "URI", value_parser = parse_document_uri, required_unless_present_any = ["url", "stdin"])
        )]
        #[cfg_attr(
            not(feature = "url-surface"),
            arg(value_name = "URI", value_parser = parse_document_uri, required_unless_present = "stdin")
        )]
        uri: Option<String>,

        /// HTTP(S) URL to extract.
        #[cfg(feature = "url-surface")]
        #[arg(long, conflicts_with_all = ["uri", "stdin"])]
        url: Option<String>,

        /// Read document bytes from stdin.
        #[cfg_attr(
            feature = "url-surface",
            arg(long, conflicts_with_all = ["uri", "url"])
        )]
        #[cfg_attr(not(feature = "url-surface"), arg(long, conflicts_with = "uri"))]
        stdin: bool,

        /// Path to config file (TOML, YAML, or JSON). If not specified, searches for xberg.toml/yaml/yml/json in the current directory and its parents, up to the repository root or home directory, then the user config directory.
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Skip project and user config discovery and start from built-in defaults.
        #[arg(long, conflicts_with = "config")]
        no_config_discovery: bool,

        /// Inline JSON configuration. Applied after config file but before individual flags.
        ///
        /// Example: --config-json '{"ocr":{"backend":"tesseract"},"chunking":{"max_size":1000}}'
        #[arg(long)]
        config_json: Option<String>,

        /// Base64-encoded JSON configuration. Useful for shell environments where quotes are problematic.
        ///
        /// Example: --config-json-base64 eyJvY3IiOnsiYmFja2VuZCI6InRlc3NlcmFjdCJ9fQ==
        #[arg(long)]
        config_json_base64: Option<String>,

        /// MIME type hint (auto-detected if not provided)
        #[arg(short, long)]
        mime_type: Option<String>,

        /// Output format for CLI results (text or json).
        ///
        /// Controls how the CLI displays results, not the extraction content format.
        #[arg(short, long, default_value = "text")]
        format: WireFormat,

        /// Process only the first N pages of a PDF, including blank pages. Omit to process all pages.
        #[arg(long, value_name = "N")]
        pdf_page_limit: Option<NonZeroUsize>,

        /// Directory where extracted image files are written (text/toon output only).
        ///
        /// When `--extract-images` is used with text or toon format, the markdown content
        /// references image files by name (e.g. `image_0.png`). Pass this flag to control where
        /// those files land. Defaults to the current working directory when not specified.
        /// Ignored for `--format json` because JSON embeds image bytes inline.
        /// The directory must already exist.
        #[arg(long, value_name = "DIR")]
        image_dir: Option<PathBuf>,

        /// Write extracted content to this file instead of stdout.
        ///
        /// The destination's parent directory must exist. Existing files are never overwritten.
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Extraction configuration overrides
        #[command(flatten)]
        overrides: ExtractionOverrides,
    },

    /// Batch extract from multiple documents
    Batch {
        /// Paths to documents
        #[arg(value_parser = parse_batch_path)]
        paths: Vec<PathBuf>,

        /// JSON or JSONL manifest containing batch inputs.
        #[arg(long)]
        input: Option<PathBuf>,

        /// Format for --input.
        #[arg(long, value_enum)]
        input_format: Option<BatchInputFormat>,

        /// Path to config file (TOML, YAML, or JSON). If not specified, searches for xberg.toml/yaml/yml/json in the current directory and its parents, up to the repository root or home directory, then the user config directory.
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Skip project and user config discovery and start from built-in defaults.
        #[arg(long, conflicts_with = "config")]
        no_config_discovery: bool,

        /// Inline JSON configuration. Applied after config file but before individual flags.
        ///
        /// Example: --config-json '{"ocr":{"backend":"tesseract"},"chunking":{"max_size":1000}}'
        #[arg(long)]
        config_json: Option<String>,

        /// Base64-encoded JSON configuration. Useful for shell environments where quotes are problematic.
        ///
        /// Example: --config-json-base64 eyJvY3IiOnsiYmFja2VuZCI6InRlc3NlcmFjdCJ9fQ==
        #[arg(long)]
        config_json_base64: Option<String>,

        /// Output format for CLI results (text or json).
        ///
        /// Controls how the CLI displays results, not the extraction content format.
        #[arg(short, long, default_value = "text")]
        format: WireFormat,

        /// Directory where extracted image files are written (text/toon output only).
        ///
        /// When `--extract-images` is used with text or toon format, the markdown content
        /// references image files by name (e.g. `image_0.png`). Pass this flag to control where
        /// those files land. Defaults to the current working directory when not specified.
        /// Ignored for `--format json` because JSON embeds image bytes inline.
        /// The directory must already exist.
        #[arg(long, value_name = "DIR")]
        image_dir: Option<PathBuf>,

        /// Write each extracted document to a file in this directory.
        ///
        /// Output names are derived from input names and the content format. The directory must
        /// already exist; existing files and colliding input names are rejected.
        #[arg(long, value_name = "DIR")]
        output_dir: Option<PathBuf>,

        /// Write results as they finish instead of after the whole batch; URL inputs arrive in windows.
        ///
        /// With `--format json` the output is JSON Lines: one `{"result": ...}` or `{"error": ...}`
        /// object per line in completion order (URL inputs and recursive document-URL following deliver in
        /// windows), then a final `{"summary": ...}` line. With `--format text`
        /// documents print as they finish. Peak memory is bounded by the inputs in flight; TOON is not supported.
        #[arg(long)]
        stream: bool,

        /// Extraction configuration overrides
        #[command(flatten)]
        overrides: ExtractionOverrides,

        /// Path to a JSON file mapping file paths to per-file extraction config overrides.
        /// The JSON should be an object where keys are file paths and values are FileExtractionConfig objects.
        /// Each section is merged over the batch config section, so unnamed fields are kept; null inherits.
        /// Example: {"doc1.pdf": {"ocr_mode": {"mode": "force"}}, "doc2.pdf": {"output_format": "markdown"}}
        #[arg(long)]
        file_configs: Option<PathBuf>,
    },

    /// Detect MIME type of a file
    Detect {
        /// Path to the file
        path: PathBuf,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// List all supported document formats
    Formats {
        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Show version information
    Version {
        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Cache management operations
    Cache {
        #[command(subcommand)]
        command: CacheCommands,
    },

    /// Manage tree-sitter grammar parsers
    #[cfg(feature = "tree-sitter")]
    TreeSitter {
        #[command(subcommand)]
        command: TreeSitterCommands,
    },

    /// Probe configured backends and report what will actually execute on this host
    Doctor {
        /// Path to config file (TOML, YAML, or JSON). If not specified, searches for xberg.toml/yaml/yml/json in the current directory and its parents, up to the repository root or home directory, then the user config directory.
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Skip project and user config discovery and start from built-in defaults.
        #[arg(long, conflicts_with = "config")]
        no_config_discovery: bool,

        /// Output format
        #[arg(short, long, default_value = "text")]
        format: WireFormat,

        /// Delete stray files reported in xberg-owned cache directories after probing
        #[arg(long)]
        clean: bool,

        /// Hugging Face cache root to inspect for staged experimental candidates
        #[cfg(any(feature = "captioning-onnx", feature = "classification-onnx"))]
        #[arg(long, value_name = "DIR")]
        cache_dir: Option<PathBuf>,

        /// Inspect this experimental captioning candidate instead of every candidate
        #[cfg(feature = "captioning-onnx")]
        #[arg(long, value_name = "ID")]
        captioning_model: Option<String>,

        /// Captioning graph quantization: quantized (default) or fp32
        #[cfg(feature = "captioning-onnx")]
        #[arg(long, value_name = "PRECISION")]
        captioning_precision: Option<String>,

        /// Captioning backend; only onnx_cpu is implemented
        #[cfg(feature = "captioning-onnx")]
        #[arg(long, value_name = "BACKEND")]
        captioning_backend: Option<String>,

        /// Inspect this experimental classification candidate instead of every candidate
        #[cfg(feature = "classification-onnx")]
        #[arg(long, value_name = "ID")]
        classification_model: Option<String>,

        /// Classification graph quantization; only quantized is usable on this host
        #[cfg(feature = "classification-onnx")]
        #[arg(long, value_name = "PRECISION")]
        classification_precision: Option<String>,

        /// Classification backend; only onnx_cpu is implemented
        #[cfg(feature = "classification-onnx")]
        #[arg(long, value_name = "BACKEND")]
        classification_backend: Option<String>,
    },

    /// Start the API server
    ///
    /// Configuration is loaded with the following precedence (highest to lowest):
    /// 1. CLI arguments (--host, --port, --warm)
    /// 2. Environment variables (XBERG_HOST, XBERG_PORT, XBERG_WARM and the extraction
    ///    variables such as XBERG_OCR_BACKEND)
    /// 3. Config file (TOML, YAML, or JSON)
    /// 4. Built-in defaults (127.0.0.1:8000)
    ///
    /// A request's config applies over the server's, and a per-input config over the request's.
    ///
    /// The config file can hold both extraction settings and a `[server]` table. The table is read
    /// only from a file passed with --config; a discovered file that sets something in it stops
    /// the command.
    #[cfg(feature = "api")]
    Serve {
        /// Host to bind to (e.g., "127.0.0.1" or "0.0.0.0"). CLI arg overrides config file and env vars.
        #[arg(short = 'H', long)]
        host: Option<String>,

        /// Port to bind to. CLI arg overrides config file and env vars.
        #[arg(short, long)]
        port: Option<u16>,

        /// Model families to build before GET /ready answers 200, comma-separated: layout, embeddings. Equivalent to XBERG_WARM and overrides it; an empty value disables startup warming.
        #[arg(long, value_name = "FAMILIES")]
        warm: Option<String>,

        /// Path to config file (TOML, YAML, or JSON). If not specified, searches for xberg.toml/yaml/yml/json in the current directory and its parents, up to the repository root or home directory, then the user config directory.
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Skip project and user config discovery and start from built-in defaults.
        #[arg(long, conflicts_with = "config")]
        no_config_discovery: bool,
    },

    /// Start the MCP (Model Context Protocol) server
    ///
    /// The extraction config is the config file (given or discovered) with the XBERG_*
    /// extraction variables applied over it. The HTTP address comes from --host and --port only.
    ///
    /// The `[mcp]` table is read only from a file passed with --config; a discovered file that
    /// sets something in it stops the command.
    #[cfg(feature = "mcp")]
    Mcp {
        /// Path to config file (TOML, YAML, or JSON). If not specified, searches for xberg.toml/yaml/yml/json in the current directory and its parents, up to the repository root or home directory, then the user config directory.
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Skip project and user config discovery and start from built-in defaults.
        #[arg(long, conflicts_with = "config")]
        no_config_discovery: bool,

        /// Transport mode
        #[arg(long, value_enum, ignore_case = true, default_value = "stdio")]
        transport: commands::McpTransport,

        /// HTTP host (only for --transport http)
        #[arg(long, default_value = "127.0.0.1")]
        host: String,

        /// HTTP port (only for --transport http)
        #[arg(long, default_value = "8001")]
        port: u16,

        /// Additional Host header value to accept on the HTTP transport (repeatable; only
        /// for --transport http). Extends, but never replaces, rmcp's loopback-only
        /// allowlist (localhost, 127.0.0.1, ::1) — needed when running behind a reverse
        /// proxy or ingress that forwards a different hostname. Precedence: this flag >
        /// XBERG_MCP_ALLOWED_HOSTS env var (comma-separated) > `[mcp] allowed_hosts` in the
        /// config file (only when --config is given explicitly) > default (loopback only).
        #[arg(long = "allowed-host")]
        allowed_host: Vec<String>,
    },

    /// API utilities
    #[cfg(feature = "api")]
    Api {
        #[command(subcommand)]
        command: ApiCommands,
    },

    /// Generate embeddings for text
    ///
    /// Generates vector embeddings for one or more text inputs using a specified preset model
    /// or an LLM provider. Reads from --text flag or stdin if no text is provided.
    #[cfg(feature = "embeddings")]
    Embed {
        /// Text to embed. Can be specified multiple times for batch embedding.
        #[arg(long)]
        text: Vec<String>,

        /// Embedding preset (fast, balanced, quality, multilingual). Used with --provider local.
        #[arg(long, default_value = "balanced")]
        preset: String,

        /// Embedding provider: "local" (default, ONNX) or "llm" (liter-llm)
        #[arg(long, default_value = "local")]
        provider: String,

        /// LLM model for provider-hosted embeddings (e.g., "openai/text-embedding-3-small").
        /// Required when --provider is "llm".
        #[arg(long)]
        model: Option<String>,

        /// File holding the API key for the LLM provider. Falls back to XBERG_LLM_API_KEY.
        #[arg(long, value_name = "PATH")]
        api_key_file: Option<PathBuf>,

        /// Time limit in seconds for the embedding call, not counting a local model's download
        /// and load. 0 disables the limit [default: 60]
        #[arg(long)]
        timeout_secs: Option<u64>,

        /// Output format (text or json)
        #[arg(short, long, default_value = "json")]
        format: WireFormat,
    },

    /// Chunk text for processing
    ///
    /// Splits text into chunks using configurable size and overlap.
    /// Reads from --text flag or stdin if no text is provided.
    #[cfg(feature = "core-cli")]
    Chunk {
        /// Text to chunk. If not provided, reads from stdin.
        #[arg(long)]
        text: Option<String>,

        /// Path to config file (TOML, YAML, or JSON)
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Chunk size in characters
        #[arg(long)]
        chunk_size: Option<usize>,

        /// Chunk overlap in characters
        #[arg(long)]
        chunk_overlap: Option<usize>,

        /// Chunker type: text, markdown, yaml, or semantic
        #[arg(long, default_value = "text")]
        chunker_type: String,

        /// Tokenizer model for token-based chunk sizing (e.g., "Xenova/gpt-4o").
        /// Requires the chunking-tokenizers feature.
        #[arg(long)]
        chunking_tokenizer: Option<String>,

        /// Topic threshold for semantic chunking (0.0-1.0, default: 0.75)
        #[arg(long)]
        topic_threshold: Option<f32>,

        /// Output format (text or json)
        #[arg(short, long, default_value = "json")]
        format: WireFormat,
    },

    /// Generate shell completions
    ///
    /// Outputs shell completion scripts for the specified shell.
    /// Install with: eval "$(xberg completions bash)"
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
}

#[cfg(feature = "api")]
#[derive(Subcommand)]
enum ApiCommands {
    /// Output the OpenAPI schema (JSON)
    ///
    /// Prints the full OpenAPI 3.1 specification for the xberg REST API.
    /// Useful for code generation, documentation, and API client tooling.
    Schema,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once per process; boxing would only reshape the clap derive
enum CacheCommands {
    /// Show cache statistics
    Stats {
        /// Cache base directory (default: XBERG_CACHE_DIR, else the platform cache directory for xberg)
        #[arg(short, long)]
        cache_dir: Option<PathBuf>,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Clear the Xberg-managed cache (does not clear shared Hugging Face files)
    Clear {
        /// Cache base directory (default: XBERG_CACHE_DIR, else the platform cache directory for xberg)
        #[arg(short, long)]
        cache_dir: Option<PathBuf>,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Output model manifest (expected model files, checksums, sizes)
    ///
    /// Outputs a JSON manifest of all model files required by xberg,
    /// including their relative paths, SHA256 checksums, and sizes.
    /// Used for pre-populating model caches in containerized deployments.
    Manifest {
        /// Output format (text or json)
        #[arg(short, long, default_value = "json")]
        format: WireFormat,
    },

    #[cfg(all(
        unix,
        any(
            feature = "embeddings",
            feature = "layout-detection",
            feature = "paddle-ocr",
            feature = "ner-onnx",
            feature = "classification-onnx",
            feature = "captioning-onnx",
            feature = "reranker",
            feature = "sparse-embeddings",
            feature = "late-interaction",
            feature = "transcription"
        )
    ))]
    /// Record the SHA-256 identity of every file in a read-only model store
    ///
    /// Writes `.xberg-store-manifest` in the store root so processes that find the
    /// store through XBERG_MODEL_PATH can skip re-hashing files. Run as root against
    /// a store the runtime user cannot write; the manifest is ignored otherwise.
    SealModelStore {
        /// Model store root (a Hugging Face cache root listed in XBERG_MODEL_PATH)
        root: PathBuf,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Seed the complete pinned PaddleOCR and Sceptre model catalog
    #[cfg(all(feature = "paddle-ocr", feature = "sceptre-ocr"))]
    SeedClassicOcr {
        /// Dedicated Hugging Face cache root to populate
        #[arg(long, value_parser = commands::cache::parse_nonempty_cache_dir)]
        cache_dir: PathBuf,

        /// Output format
        #[arg(short, long, default_value = "json")]
        format: WireFormat,
    },

    /// Download model artifacts eagerly
    ///
    /// Downloads model artifacts for offline/container use. Unlike normal
    /// operation which downloads lazily on first use, this ensures selected
    /// models are available for offline use. Hugging Face models remain in the
    /// standard HF cache; Xberg does not copy them into its own cache.
    ///
    /// Use --all-embeddings to also download all 4 embedding model presets,
    /// or `--embedding-model <preset>` to download a specific one.
    ///
    /// By default, only the core layout models (rtdetr + tatr) are downloaded.
    /// Use --all-table-models to also download SLANeXT variants (~730MB).
    ///
    /// Use --ner to download the default GLiNER NER model, --ner-model <MODEL>
    /// for a specific GLiNER alias/catalog id, or --all-ner-models for every
    /// known GLiNER NER model.
    #[cfg(any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "paddle-ocr",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    Warm {
        /// Xberg cache directory; for HF models, an explicit HF cache root
        ///
        /// Without this option, HF models follow HF_HUB_CACHE, HF_HOME, and
        /// platform defaults instead of the Xberg cache directory.
        #[arg(short, long)]
        cache_dir: Option<PathBuf>,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,

        /// Download all embedding model presets (fast, balanced, quality, multilingual)
        #[cfg(feature = "embeddings")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_embeddings: bool,

        /// Download a specific embedding model preset
        #[cfg(feature = "embeddings")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "PRESET")]
        embedding_model: Option<String>,

        /// Download all table structure models including SLANeXT variants (~730MB)
        #[cfg(feature = "layout-detection")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(
            long,
            help = "Download all table structure models including SLANeXT variants (~730MB)"
        )]
        all_table_models: bool,

        /// Also download the weights of this layout model: rt_detr (always included), pp_doc_layout_v3 (~131MB) or pp_doc_layout_v4 (~137MB)
        #[cfg(feature = "layout-detection")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(
            long,
            help = "Also download the weights of this layout model: rt_detr (always included), pp_doc_layout_v3 (~131MB) or pp_doc_layout_v4 (~137MB)"
        )]
        layout_model: Option<String>,

        /// Download all tree-sitter grammar parsers
        #[cfg(feature = "tree-sitter")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_grammars: bool,

        /// Download specific tree-sitter grammar groups (comma-separated: web,systems,scripting,data,jvm,functional)
        #[cfg(feature = "tree-sitter")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "GROUPS", value_delimiter = ',')]
        grammar_groups: Option<Vec<String>>,

        /// Download specific tree-sitter grammars by language name (comma-separated)
        #[cfg(feature = "tree-sitter")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "LANGUAGES", value_delimiter = ',')]
        grammars: Option<Vec<String>>,

        /// Download the default xberg GLiNER NER model alias
        #[cfg(feature = "ner-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        ner: bool,

        /// Download a specific xberg GLiNER NER model alias or catalog id
        #[cfg(feature = "ner-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "MODEL")]
        ner_model: Option<String>,

        /// Download every GLiNER NER model variant xberg knows about
        #[cfg(feature = "ner-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_ner_models: bool,

        /// Download every reranker model preset
        #[cfg(feature = "reranker")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_reranker_models: bool,

        /// Download a specific reranker preset
        #[cfg(feature = "reranker")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "PRESET")]
        reranker_model: Option<String>,

        /// Download every sparse embedding model preset
        #[cfg(feature = "sparse-embeddings")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_sparse_embedding_models: bool,

        /// Download a specific sparse embedding preset
        #[cfg(feature = "sparse-embeddings")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "PRESET")]
        sparse_embedding_model: Option<String>,

        /// Download every late-interaction model preset
        #[cfg(feature = "late-interaction")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_late_interaction_models: bool,

        /// Download a specific late-interaction preset
        #[cfg(feature = "late-interaction")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "PRESET")]
        late_interaction_model: Option<String>,

        /// Download every Whisper transcription model
        #[cfg(feature = "transcription")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long)]
        all_whisper_models: bool,

        /// Download a specific Whisper model: tiny, base, small, medium or large_v3
        #[cfg(feature = "transcription")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "MODEL")]
        whisper_model: Option<String>,

        /// Stage an experimental local captioning candidate so its first request needs no network
        #[cfg(feature = "captioning-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "ID")]
        captioning_model: Option<String>,

        /// Captioning graph quantization: quantized (default) or fp32
        #[cfg(feature = "captioning-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "PRECISION")]
        captioning_precision: Option<String>,

        /// Captioning backend; only onnx_cpu is implemented
        #[cfg(feature = "captioning-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "BACKEND")]
        captioning_backend: Option<String>,

        /// Stage an experimental local classification candidate so its first request needs no network
        #[cfg(feature = "classification-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "ID")]
        classification_model: Option<String>,

        /// Classification graph quantization; only quantized is usable on this host
        #[cfg(feature = "classification-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "PRECISION")]
        classification_precision: Option<String>,

        /// Classification backend; only onnx_cpu is implemented
        #[cfg(feature = "classification-onnx")]
        #[cfg_attr(any(feature = "ocr", feature = "paddle-ocr"), arg(conflicts_with = "tessdata_only"))]
        #[arg(long, value_name = "BACKEND")]
        classification_backend: Option<String>,

        /// Tesseract model sets to download (comma-separated: fast,best); default: the default set
        #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
        #[arg(long, value_name = "SETS", value_delimiter = ',')]
        tessdata_model: Vec<commands::overrides::TessdataModelArg>,

        /// Tesseract languages to download (comma-separated, e.g. eng,deu); default: all 126 pinned
        #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
        #[arg(long, value_name = "LANGUAGES", value_delimiter = ',')]
        tessdata_languages: Vec<String>,

        /// Download only Tesseract models, skipping PaddleOCR and every other model family
        #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
        #[arg(long)]
        tessdata_only: bool,
    },
}

#[cfg(feature = "tree-sitter")]
#[derive(Subcommand)]
enum TreeSitterCommands {
    /// Download tree-sitter grammar parsers
    ///
    /// Downloads specific languages by name, all available languages (--all),
    /// language groups (--groups), or resolves cache_dir/languages/groups from
    /// the auto-discovered xberg config's [tree_sitter] section (--from-config).
    Download {
        /// Language names to download (e.g., python rust go)
        languages: Vec<String>,

        /// Download all available languages
        #[arg(long)]
        all: bool,

        /// Download specific language groups (comma-separated: web,systems,scripting,data,jvm,functional)
        #[arg(long, value_name = "GROUPS", value_delimiter = ',')]
        groups: Option<Vec<String>>,

        /// Grammar cache directory. CLI arg overrides the config file's tree_sitter.cache_dir.
        #[arg(long)]
        cache_dir: Option<PathBuf>,

        /// Resolve cache_dir/languages/groups from the auto-discovered xberg config's
        /// [tree_sitter] section. Explicit CLI args (--cache-dir, languages, --groups) still win.
        #[arg(long)]
        from_config: bool,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// List available or downloaded tree-sitter languages
    List {
        /// Only list already-downloaded languages
        #[arg(long)]
        downloaded: bool,

        /// Filter languages by name substring
        #[arg(long)]
        filter: Option<String>,

        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Show the effective tree-sitter grammar cache directory
    CacheDir {
        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },

    /// Clear all cached tree-sitter grammar parser shared libraries
    Clean {
        /// Output format (text or json)
        #[arg(short, long, default_value = "text")]
        format: WireFormat,
    },
}

/// The error for a `true` or `false` given where a document belongs: the on/off flags take no
/// value, so the word after one would otherwise be read as an input.
fn reject_boolean_word(value: &str) -> std::result::Result<(), String> {
    if matches!(value, "true" | "false") {
        return Err(format!(
            "`{value}` is not a document: on/off flags take no value, so use --x or --no-x \
             (write ./{value} for a file of that name)"
        ));
    }
    Ok(())
}

fn parse_document_uri(value: &str) -> std::result::Result<String, String> {
    reject_boolean_word(value)?;
    Ok(value.to_string())
}

fn parse_batch_path(value: &str) -> std::result::Result<PathBuf, String> {
    reject_boolean_word(value)?;
    if value.is_empty() {
        return Err("a document path cannot be empty".to_string());
    }
    Ok(PathBuf::from(value))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WireFormat {
    Text,
    Json,
    Toon,
}

impl std::str::FromStr for WireFormat {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "text" => Ok(WireFormat::Text),
            "json" => Ok(WireFormat::Json),
            "toon" => Ok(WireFormat::Toon),
            _ => Err(format!("Invalid format: {}. Use 'text', 'json', or 'toon'", s)),
        }
    }
}

/// Content output format for extraction results.
///
/// Controls the format of the extracted content (not the CLI output format).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum ContentOutputFormatArg {
    /// Plain text
    Plain,
    /// Markdown format (default)
    Markdown,
    /// Djot markup format
    Djot,
    /// HTML format
    Html,
    /// JSON tree format with heading-driven sections
    Json,
    /// Docling DocTags tag-stream format (tables as OTSL)
    DocTags,
    /// Office Open XML document, written to stdout as binary
    Docx,
    /// PDF document, written to stdout as binary
    Pdf,
}

impl From<ContentOutputFormatArg> for ContentOutputFormat {
    fn from(arg: ContentOutputFormatArg) -> Self {
        match arg {
            ContentOutputFormatArg::Plain => ContentOutputFormat::Plain,
            ContentOutputFormatArg::Markdown => ContentOutputFormat::Markdown,
            ContentOutputFormatArg::Djot => ContentOutputFormat::Djot,
            ContentOutputFormatArg::Html => ContentOutputFormat::Html,
            ContentOutputFormatArg::Json => ContentOutputFormat::Json,
            ContentOutputFormatArg::DocTags => ContentOutputFormat::DocTags,
            ContentOutputFormatArg::Docx => {
                ContentOutputFormat::Custom(commands::extract::DOCX_CONTENT_FORMAT.to_string())
            }
            ContentOutputFormatArg::Pdf => {
                ContentOutputFormat::Custom(commands::extract::PDF_CONTENT_FORMAT.to_string())
            }
        }
    }
}

#[expect(
    clippy::print_stdout,
    reason = "the detected MIME type is the command's stdout result output"
)]
fn detect_command(path: PathBuf, format: WireFormat) -> Result<()> {
    validate_file_exists(&path)?;

    let path_str = path.to_string_lossy().to_string();
    let mime_type = detect_file_mime_type(&path, &SecurityLimits::default()).with_context(|| {
        format!(
            "Failed to detect MIME type for file '{}'. Ensure the file is readable.",
            path.display()
        )
    })?;

    match format {
        WireFormat::Text => {
            println!("{}", style::success(&mime_type));
        }
        WireFormat::Json => {
            let output = json!({
                "path": path_str,
                "mime_type": mime_type,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&output)
                    .context("Failed to serialize MIME type detection result to JSON")?
            );
        }
        WireFormat::Toon => {
            let output = json!({
                "path": path_str,
                "mime_type": mime_type,
            });
            println!(
                "{}",
                serde_toon::to_string(&output).context("Failed to serialize MIME type detection result to TOON")?
            );
        }
    }
    Ok(())
}

#[expect(
    clippy::print_stdout,
    reason = "version information is the command's stdout result output"
)]
fn version_command(format: WireFormat) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let name = env!("CARGO_PKG_NAME");

    match format {
        WireFormat::Text => {
            println!("{} {}", style::label(name), style::success(version));
        }
        WireFormat::Json => {
            let output = version_json();
            println!(
                "{}",
                serde_json::to_string_pretty(&output).context("Failed to serialize version information to JSON")?
            );
        }
        WireFormat::Toon => {
            let output = json!({
                "name": name,
                "version": version,
            });
            println!(
                "{}",
                serde_toon::to_string(&output).context("Failed to serialize version information to TOON")?
            );
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            use std::io::Write as _;
            // A closed stderr must not replace the exit code with a panic.
            let _ = writeln!(std::io::stderr(), "Error: {error:?}");
            std::process::ExitCode::from(exit::exit_code(&error) as u8)
        }
    }
}

#[expect(
    clippy::print_stdout,
    reason = "formats/api-schema results are the CLI's stdout output contract"
)]
fn run() -> Result<()> {
    let flag = |name| std::env::var_os(name).as_deref() == Some(std::ffi::OsStr::new("1"));
    let disable_arena = flag("XBERG_PROOF_DISABLE_ORT_CPU_ARENA");
    let disable_pattern = flag("XBERG_PROOF_DISABLE_ORT_MEMORY_PATTERN");
    if disable_arena || disable_pattern {
        xberg::set_ort_session_options(&xberg::OrtSessionOptions {
            cpu_arena: !disable_arena,
            memory_pattern: !disable_pattern,
            ..Default::default()
        });
    }

    #[cfg(all(target_os = "macos", feature = "ocr"))]
    large_blocks::map_large_pix_data();

    // Captured as early as feasible for the optional per-stage cold-start timing breakdown (see
    // `commands::extract::stage_timing_requested`). Gated on the env var so the timing path is
    // fully zero-cost (no `Instant::now()` call, no state) when stage timing isn't requested. ~keep
    let process_start = commands::extract::stage_timing_requested().then(Instant::now);

    let cli = Cli::parse();

    let env_filter = logging::build_env_filter(cli.log_level.as_deref());

    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_writer(std::io::stderr)
        .finish();

    let _ = subscriber.try_init();

    match cli.command {
        Commands::Extract {
            uri,
            #[cfg(feature = "url-surface")]
            url,
            stdin,
            config: config_path,
            no_config_discovery,
            config_json,
            config_json_base64,
            mime_type,
            format,
            pdf_page_limit,
            image_dir,
            output,
            overrides,
        } => {
            let input = resolve_extract_input(
                uri,
                #[cfg(feature = "url-surface")]
                url,
                stdin,
            )?;
            validate_extract_input(&input)?;
            if let Some(ref dir) = image_dir {
                validate_output_dir(dir)?;
            }
            overrides.validate().exit_with(CliExit::Usage)?;
            #[cfg(feature = "redaction")]
            let overrides = overrides.read_redaction_findings_stdin(stdin)?;

            let (config, runtime) = extraction_config(
                config_path,
                !no_config_discovery,
                config_json,
                config_json_base64,
                overrides,
            )?;
            configure_process_runtime(&runtime)?;

            extract_command(
                input,
                config,
                mime_type,
                format,
                commands::extract::ExtractDestinations { image_dir, output },
                pdf_page_limit,
                process_start,
            )?;
        }

        Commands::Batch {
            paths,
            input,
            input_format,
            config: config_path,
            no_config_discovery,
            config_json,
            config_json_base64,
            format,
            image_dir,
            output_dir,
            stream,
            overrides,
            file_configs,
        } => {
            let input_uris = resolve_batch_inputs(paths, input, input_format)?;
            validate_batch_input_uris(&input_uris)?;
            if let Some(ref dir) = image_dir {
                validate_output_dir(dir)?;
            }
            if let Some(ref dir) = output_dir {
                validate_output_dir(dir)?;
            }
            overrides.validate().exit_with(CliExit::Usage)?;
            #[cfg(feature = "redaction")]
            let overrides = overrides.read_redaction_findings_stdin(false)?;

            let (config, runtime) = extraction_config(
                config_path,
                !no_config_discovery,
                config_json,
                config_json_base64,
                overrides,
            )?;
            configure_process_runtime(&runtime)?;

            let file_configs_map = if let Some(file_configs_path) = file_configs {
                let file_configs_json = std::fs::read_to_string(&file_configs_path)
                    .with_context(|| format!("Failed to read file configs from '{}'", file_configs_path.display()))
                    .exit_with(CliExit::InvalidConfig)?;
                let map: std::collections::HashMap<String, serde_json::Value> =
                    serde_json::from_str(&file_configs_json)
                        .with_context(|| {
                            format!(
                                "Failed to parse file configs JSON from '{}'",
                                file_configs_path.display()
                            )
                        })
                        .exit_with(CliExit::InvalidConfig)?;
                Some(map)
            } else {
                None
            };
            batch_command(
                input_uris,
                file_configs_map,
                config,
                format,
                image_dir,
                output_dir,
                stream,
            )?;
        }

        Commands::Detect { path, format } => detect_command(path, format)?,

        Commands::Formats { format } => {
            // Resolved against the extractor registry rather than the core's static catalogue,
            // so this reports what the binary can actually extract. See `commands::formats`.
            let formats = compiled_in_formats()?;
            match format {
                WireFormat::Text => {
                    println!("{:<15} {}", style::label("EXTENSION"), style::label("MIME TYPE"));
                    println!("{}", style::dim(&format!("{:<15} ---------", "---------")));
                    for f in &formats {
                        println!("{:<15} {}", style::success(&extension_label(&f.extension)), f.mime_type);
                    }
                }
                WireFormat::Json => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&formats).context("Failed to serialize formats to JSON")?
                    );
                }
                WireFormat::Toon => {
                    println!(
                        "{}",
                        serde_toon::to_string(&formats).context("Failed to serialize formats to TOON")?
                    );
                }
            }
        }

        Commands::Version { format } => version_command(format)?,

        #[cfg(feature = "api")]
        Commands::Serve {
            host: cli_host,
            port: cli_port,
            warm: cli_warm,
            config: config_path,
            no_config_discovery,
        } => {
            let (mut extraction_config, runtime) = commands::config::load_server_command_config(
                config_path.clone(),
                !no_config_discovery,
                "server",
                commands::config::holds_server_settings,
            )?;
            configure_process_runtime(&runtime)?;
            extraction_config
                .apply_env_overrides()
                .exit_with(CliExit::InvalidConfig)?;
            serve_command(cli_host, cli_port, cli_warm, extraction_config, config_path)?;
        }

        #[cfg(feature = "mcp")]
        Commands::Mcp {
            config: config_path,
            no_config_discovery,
            transport,
            #[cfg(feature = "mcp-http")]
            host,
            #[cfg(feature = "mcp-http")]
            port,
            #[cfg(not(feature = "mcp-http"))]
            host,
            #[cfg(not(feature = "mcp-http"))]
            port,
            allowed_host,
        } => {
            let settings = resolve_mcp_settings(&allowed_host, config_path.as_deref())?;
            let (mut config, runtime) = commands::config::load_server_command_config(
                config_path,
                !no_config_discovery,
                "mcp",
                commands::config::holds_mcp_settings,
            )?;
            configure_process_runtime(&runtime)?;
            config.apply_env_overrides().exit_with(CliExit::InvalidConfig)?;
            let http_options = commands::server::McpTransportOptions { host, port };
            mcp_command(config, transport, settings, http_options)?;
        }

        Commands::Cache { command } => match command {
            CacheCommands::Stats { cache_dir, format } => {
                stats_command(cache_dir, format)?;
            }
            CacheCommands::Clear { cache_dir, format } => {
                clear_command(cache_dir, format)?;
            }
            CacheCommands::Manifest { format } => {
                manifest_command(format)?;
            }
            #[cfg(all(
                unix,
                any(
                    feature = "embeddings",
                    feature = "layout-detection",
                    feature = "paddle-ocr",
                    feature = "ner-onnx",
                    feature = "classification-onnx",
                    feature = "captioning-onnx",
                    feature = "reranker",
                    feature = "sparse-embeddings",
                    feature = "late-interaction",
                    feature = "transcription"
                )
            ))]
            CacheCommands::SealModelStore { root, format } => {
                seal_model_store_command(root, format)?;
            }
            #[cfg(all(feature = "paddle-ocr", feature = "sceptre-ocr"))]
            CacheCommands::SeedClassicOcr { cache_dir, format } => {
                seed_classic_ocr_command(cache_dir, format)?;
            }
            #[cfg(any(
                feature = "embeddings",
                feature = "layout-detection",
                feature = "paddle-ocr",
                feature = "tree-sitter",
                feature = "ner-onnx",
                feature = "classification-onnx",
                feature = "captioning-onnx",
                feature = "reranker",
                feature = "sparse-embeddings",
                feature = "late-interaction",
                feature = "transcription"
            ))]
            CacheCommands::Warm {
                cache_dir,
                format,
                #[cfg(feature = "embeddings")]
                all_embeddings,
                #[cfg(feature = "embeddings")]
                embedding_model,
                #[cfg(feature = "layout-detection")]
                all_table_models,
                #[cfg(feature = "layout-detection")]
                layout_model,
                #[cfg(feature = "tree-sitter")]
                all_grammars,
                #[cfg(feature = "tree-sitter")]
                grammar_groups,
                #[cfg(feature = "tree-sitter")]
                grammars,
                #[cfg(feature = "ner-onnx")]
                ner,
                #[cfg(feature = "ner-onnx")]
                ner_model,
                #[cfg(feature = "ner-onnx")]
                all_ner_models,
                #[cfg(feature = "reranker")]
                all_reranker_models,
                #[cfg(feature = "reranker")]
                reranker_model,
                #[cfg(feature = "sparse-embeddings")]
                all_sparse_embedding_models,
                #[cfg(feature = "sparse-embeddings")]
                sparse_embedding_model,
                #[cfg(feature = "late-interaction")]
                all_late_interaction_models,
                #[cfg(feature = "late-interaction")]
                late_interaction_model,
                #[cfg(feature = "transcription")]
                all_whisper_models,
                #[cfg(feature = "transcription")]
                whisper_model,
                #[cfg(feature = "captioning-onnx")]
                captioning_model,
                #[cfg(feature = "captioning-onnx")]
                captioning_precision,
                #[cfg(feature = "captioning-onnx")]
                captioning_backend,
                #[cfg(feature = "classification-onnx")]
                classification_model,
                #[cfg(feature = "classification-onnx")]
                classification_precision,
                #[cfg(feature = "classification-onnx")]
                classification_backend,
                #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
                tessdata_model,
                #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
                tessdata_languages,
                #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
                tessdata_only,
            } => {
                let options = WarmOptions {
                    #[cfg(feature = "embeddings")]
                    all_embeddings,
                    #[cfg(feature = "embeddings")]
                    embedding_model,
                    #[cfg(feature = "layout-detection")]
                    all_table_models,
                    #[cfg(feature = "layout-detection")]
                    layout_model,
                    #[cfg(feature = "tree-sitter")]
                    all_grammars,
                    #[cfg(feature = "tree-sitter")]
                    grammar_groups,
                    #[cfg(feature = "tree-sitter")]
                    grammars,
                    #[cfg(feature = "ner-onnx")]
                    ner,
                    #[cfg(feature = "ner-onnx")]
                    ner_model,
                    #[cfg(feature = "ner-onnx")]
                    all_ner_models,
                    #[cfg(feature = "reranker")]
                    all_reranker_models,
                    #[cfg(feature = "reranker")]
                    reranker_model,
                    #[cfg(feature = "sparse-embeddings")]
                    all_sparse_embedding_models,
                    #[cfg(feature = "sparse-embeddings")]
                    sparse_embedding_model,
                    #[cfg(feature = "late-interaction")]
                    all_late_interaction_models,
                    #[cfg(feature = "late-interaction")]
                    late_interaction_model,
                    #[cfg(feature = "transcription")]
                    all_whisper_models,
                    #[cfg(feature = "transcription")]
                    whisper_model,
                    #[cfg(any(feature = "captioning-onnx", feature = "classification-onnx"))]
                    onnx: commands::onnx_candidates::StageSelection {
                        #[cfg(feature = "captioning-onnx")]
                        captioning_model,
                        #[cfg(feature = "captioning-onnx")]
                        captioning_precision,
                        #[cfg(feature = "captioning-onnx")]
                        captioning_backend,
                        #[cfg(feature = "classification-onnx")]
                        classification_model,
                        #[cfg(feature = "classification-onnx")]
                        classification_precision,
                        #[cfg(feature = "classification-onnx")]
                        classification_backend,
                    },
                    #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
                    tessdata_models: tessdata_model.into_iter().map(Into::into).collect(),
                    #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
                    tessdata_languages,
                    #[cfg(any(feature = "ocr", feature = "paddle-ocr"))]
                    tessdata_only,
                };
                warm_command(cache_dir.clone(), format, options)?;
            }
        },

        #[cfg(feature = "tree-sitter")]
        Commands::TreeSitter { command } => match command {
            TreeSitterCommands::Download {
                languages,
                all,
                groups,
                cache_dir,
                from_config,
                format,
            } => {
                download_command(languages, all, groups, cache_dir, from_config, format)?;
            }
            TreeSitterCommands::List {
                downloaded,
                filter,
                format,
            } => {
                list_command(downloaded, filter, format)?;
            }
            TreeSitterCommands::CacheDir { format } => {
                cache_dir_command(format)?;
            }
            TreeSitterCommands::Clean { format } => {
                clean_command(format)?;
            }
        },

        Commands::Doctor {
            config,
            no_config_discovery,
            format,
            clean,
            #[cfg(any(feature = "captioning-onnx", feature = "classification-onnx"))]
            cache_dir,
            #[cfg(feature = "captioning-onnx")]
            captioning_model,
            #[cfg(feature = "captioning-onnx")]
            captioning_precision,
            #[cfg(feature = "captioning-onnx")]
            captioning_backend,
            #[cfg(feature = "classification-onnx")]
            classification_model,
            #[cfg(feature = "classification-onnx")]
            classification_precision,
            #[cfg(feature = "classification-onnx")]
            classification_backend,
        } => {
            let candidates = commands::doctor::OnnxCandidateOptions {
                #[cfg(any(feature = "captioning-onnx", feature = "classification-onnx"))]
                cache_dir,
                #[cfg(feature = "captioning-onnx")]
                captioning_model,
                #[cfg(feature = "captioning-onnx")]
                captioning_precision,
                #[cfg(feature = "captioning-onnx")]
                captioning_backend,
                #[cfg(feature = "classification-onnx")]
                classification_model,
                #[cfg(feature = "classification-onnx")]
                classification_precision,
                #[cfg(feature = "classification-onnx")]
                classification_backend,
            };
            doctor_command(config, no_config_discovery, format, clean, &candidates)?;
        }

        #[cfg(feature = "api")]
        Commands::Api { command } => match command {
            ApiCommands::Schema => {
                println!("{}", xberg::api::openapi::openapi_json());
            }
        },

        #[cfg(feature = "embeddings")]
        Commands::Embed {
            text,
            preset,
            provider,
            model,
            api_key_file,
            timeout_secs,
            format,
        } => {
            let texts = if text.is_empty() {
                vec![commands::read_stdin()?]
            } else {
                text
            };
            let options = commands::embed::EmbedProviderOptions {
                preset,
                provider,
                llm_model: model,
                llm_api_key_file: api_key_file,
                timeout_secs,
            };
            embed_command(texts, options, format)?;
        }

        #[cfg(feature = "core-cli")]
        Commands::Chunk {
            text,
            config: config_path,
            chunk_size,
            chunk_overlap,
            chunker_type,
            chunking_tokenizer,
            topic_threshold,
            format,
        } => {
            let input = match text {
                Some(t) => t,
                None => commands::read_stdin().context("No --text provided and failed to read from stdin")?,
            };

            validate_chunk_params(chunk_size, chunk_overlap).exit_with(CliExit::Usage)?;

            let base_config = load_config(config_path, true)?;
            let mut chunking_config = base_config.chunking.unwrap_or_default();

            if let Some(size) = chunk_size {
                chunking_config.max_size = size;
                if chunk_overlap.is_none() && chunking_config.overlap >= size {
                    chunking_config.overlap = size / 4;
                }
            }
            if let Some(overlap) = chunk_overlap {
                chunking_config.overlap = overlap;
            }
            match chunker_type.as_str() {
                "markdown" => chunking_config.chunker_type = xberg::ChunkerType::Markdown,
                "yaml" => chunking_config.chunker_type = xberg::ChunkerType::Yaml,
                "semantic" => chunking_config.chunker_type = xberg::ChunkerType::Semantic,
                _ => chunking_config.chunker_type = xberg::ChunkerType::Text,
            }
            #[cfg(feature = "chunking-tokenizers")]
            if let Some(ref tokenizer) = chunking_tokenizer {
                chunking_config.sizing = xberg::ChunkSizing::Tokenizer {
                    model: tokenizer.clone(),
                    cache_dir: None,
                };
            }
            #[cfg(not(feature = "chunking-tokenizers"))]
            if chunking_tokenizer.is_some() {
                anyhow::bail!("--chunking-tokenizer requires the chunking-tokenizers feature");
            }
            if topic_threshold.is_some() {
                chunking_config.topic_threshold = topic_threshold;
            }

            chunk_command(input, chunking_config, format)?;
        }

        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "xberg", &mut std::io::stdout());
        }
    }

    Ok(())
}

#[cfg(test)]
mod feature_profile_tests {
    use super::*;

    fn parse_exit_code(args: &[&str]) -> Option<i32> {
        Cli::try_parse_from(args).err().map(|error| error.exit_code())
    }

    #[test]
    fn an_api_key_is_not_a_flag_value() {
        assert_eq!(
            parse_exit_code(&["xberg", "extract", "a.txt", "--api-key", "x"]),
            Some(2)
        );
        #[cfg(feature = "ocr-surface")]
        assert_eq!(
            parse_exit_code(&["xberg", "extract", "a.txt", "--vlm-api-key", "x"]),
            Some(2)
        );
        #[cfg(feature = "embeddings")]
        assert_eq!(parse_exit_code(&["xberg", "embed", "--api-key", "x"]), Some(2));
        assert_eq!(
            parse_exit_code(&["xberg", "extract", "a.txt", "--api-key-file", "key"]),
            None
        );
    }

    #[cfg(feature = "api")]
    #[test]
    fn serve_accepts_no_config_discovery() {
        let cli = Cli::try_parse_from(["xberg", "serve", "--no-config-discovery"]).expect("clap should parse serve");
        let Commands::Serve {
            no_config_discovery, ..
        } = cli.command
        else {
            panic!("expected Commands::Serve");
        };
        assert!(no_config_discovery);
        assert!(Cli::try_parse_from(["xberg", "serve", "--no-config-discovery", "--config", "x.toml"]).is_err());
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn mcp_accepts_no_config_discovery() {
        let cli = Cli::try_parse_from(["xberg", "mcp", "--no-config-discovery"]).expect("clap should parse mcp");
        let Commands::Mcp {
            no_config_discovery, ..
        } = cli.command
        else {
            panic!("expected Commands::Mcp");
        };
        assert!(no_config_discovery);
        assert!(Cli::try_parse_from(["xberg", "mcp", "--no-config-discovery", "--config", "x.toml"]).is_err());
    }

    #[cfg(feature = "api")]
    #[test]
    fn should_parse_serve_warm_flag() {
        let parse = |args: &[&str]| {
            let args = ["xberg", "serve"].into_iter().chain(args.iter().copied());
            match Cli::try_parse_from(args).expect("clap should parse serve").command {
                Commands::Serve { warm, .. } => warm,
                _ => panic!("expected Commands::Serve"),
            }
        };
        assert_eq!(parse(&[]), None);
        assert_eq!(
            parse(&["--warm", "layout,embeddings"]),
            Some("layout,embeddings".to_string())
        );
        assert_eq!(parse(&["--warm", ""]), Some(String::new()));
    }

    #[test]
    fn version_json_includes_embedded_build_id() {
        let output = version_json();
        assert_eq!(output["build_id"], xberg::embedded_build_id());
        assert_eq!(output["version"], env!("CARGO_PKG_VERSION"));
    }

    fn command_arg_ids(command: &str) -> Vec<String> {
        Cli::command()
            .find_subcommand(command)
            .expect("command should exist")
            .get_arguments()
            .map(|arg| arg.get_id().as_str().to_owned())
            .collect()
    }

    #[cfg(not(feature = "core-cli"))]
    #[test]
    fn lean_profile_omits_chunk_command() {
        assert!(Cli::command().find_subcommand("chunk").is_none());
    }

    #[cfg(feature = "core-cli")]
    #[test]
    fn core_cli_exposes_chunk_command() {
        assert!(Cli::command().find_subcommand("chunk").is_some());
    }

    #[cfg(not(feature = "url-surface"))]
    #[test]
    fn lean_profile_omits_url_flag() {
        assert!(!command_arg_ids("extract").iter().any(|id| id == "url"));
    }

    #[test]
    fn doctor_command_is_always_exposed() {
        let args = command_arg_ids("doctor");
        for required in ["config", "no_config_discovery", "format", "clean"] {
            assert!(args.iter().any(|id| id == required), "missing doctor arg {required}");
        }
    }

    #[cfg(feature = "url-surface")]
    #[test]
    fn url_ingestion_exposes_url_flag() {
        assert!(command_arg_ids("extract").iter().any(|id| id == "url"));
    }

    #[cfg(feature = "redaction")]
    #[test]
    fn redaction_exposes_redaction_findings_flag() {
        for command in ["extract", "batch"] {
            assert!(
                command_arg_ids(command).iter().any(|id| id == "redaction_findings"),
                "missing --redaction-findings on {command}"
            );
        }
    }

    #[cfg(not(feature = "redaction"))]
    #[test]
    fn lean_profile_omits_redaction_findings_flag() {
        assert!(!command_arg_ids("extract").iter().any(|id| id == "redaction_findings"));
    }

    #[cfg(not(feature = "ocr-surface"))]
    #[test]
    fn lean_profile_omits_ocr_overrides() {
        let args = command_arg_ids("extract");
        for unavailable in ["ocr", "ocr_backend", "force_ocr"] {
            assert!(!args.iter().any(|id| id == unavailable));
        }
    }

    #[cfg(feature = "ocr-surface")]
    #[test]
    fn ocr_capable_profile_exposes_ocr_overrides() {
        let args = command_arg_ids("extract");
        for required in ["ocr", "ocr_backend", "force_ocr"] {
            assert!(args.iter().any(|id| id == required));
        }
    }

    fn extract_overrides(flags: &[&str]) -> ExtractionOverrides {
        let args = ["xberg", "extract", "a.txt"].into_iter().chain(flags.iter().copied());
        match Cli::try_parse_from(args).expect("clap should parse extract").command {
            Commands::Extract { overrides, .. } => overrides,
            _ => panic!("expected Commands::Extract"),
        }
    }

    #[test]
    fn spreadsheet_final_view_flag_does_not_consume_the_document_path() {
        let cli = Cli::try_parse_from(["xberg", "extract", "--spreadsheet-final-view", "book.xlsx"])
            .expect("a bare --spreadsheet-final-view must leave the path as the positional argument");
        let Commands::Extract { uri, overrides, .. } = cli.command else {
            panic!("expected Commands::Extract");
        };
        assert_eq!(uri.as_deref(), Some("book.xlsx"));
        assert_eq!(overrides.spreadsheet_final_view.value(), Some(true));
        assert_eq!(
            extract_overrides(&["--no-spreadsheet-final-view"])
                .spreadsheet_final_view
                .value(),
            Some(false)
        );
        assert_eq!(
            parse_exit_code(&["xberg", "extract", "a.txt", "--spreadsheet-final-view=false"]),
            Some(2)
        );
    }

    #[test]
    fn an_on_off_flag_pair_is_unset_by_default_and_the_last_one_wins() {
        assert_eq!(extract_overrides(&[]).no_cache.value(), None);
        assert_eq!(extract_overrides(&["--no-cache"]).no_cache.value(), Some(true));
        assert_eq!(extract_overrides(&["--cache"]).no_cache.value(), Some(false));
        assert_eq!(
            extract_overrides(&["--page-markers", "--no-page-markers"])
                .page_markers
                .value(),
            Some(false)
        );
        assert_eq!(
            extract_overrides(&["--no-page-markers", "--page-markers"])
                .page_markers
                .value(),
            Some(true)
        );
        #[cfg(feature = "ocr-surface")]
        assert_eq!(extract_overrides(&["--ocr", "--no-ocr"]).ocr.value(), Some(false));
    }

    #[test]
    fn a_boolean_word_is_not_read_as_a_document() {
        for args in [
            &["xberg", "extract", "a.txt", "--page-markers", "true"][..],
            &["xberg", "extract", "--page-markers", "false"],
            &["xberg", "batch", "a.txt", "--page-markers", "true"],
            &["xberg", "batch", "--page-markers", "false", "a.txt"],
        ] {
            assert_eq!(parse_exit_code(args), Some(2), "{args:?}");
        }
        assert_eq!(parse_exit_code(&["xberg", "batch", "./true"]), None);
    }

    #[test]
    fn removed_path_and_format_flags_are_usage_errors() {
        for args in [
            &["xberg", "extract", "a.txt", "--output-format", "json"][..],
            &["xberg", "extract", "a.txt", "--output-dir", "out"],
            &["xberg", "batch", "a.txt", "--output", "out"],
            &["xberg", "batch", "a.txt", "-o", "out"],
        ] {
            assert_eq!(parse_exit_code(args), Some(2), "{args:?}");
        }
    }

    #[test]
    fn extract_and_batch_default_to_text_output() {
        for command in ["extract", "batch"] {
            let cli = Cli::try_parse_from(["xberg", command, "a.txt"]).expect("clap should parse");
            let (Commands::Extract { format, .. } | Commands::Batch { format, .. }) = cli.command else {
                panic!("expected extract or batch");
            };
            assert_eq!(format, WireFormat::Text, "{command}");
        }
    }

    #[cfg(feature = "mcp")]
    #[test]
    fn mcp_transport_is_a_closed_set_in_any_case() {
        let cli = Cli::try_parse_from(["xberg", "mcp", "--transport", "HTTP"]).expect("clap should parse mcp");
        let Commands::Mcp { transport, .. } = cli.command else {
            panic!("expected Commands::Mcp");
        };
        assert_eq!(transport, commands::McpTransport::Http);
        assert_eq!(parse_exit_code(&["xberg", "mcp", "--transport", "sse"]), Some(2));
    }

    #[cfg(feature = "ocr-surface")]
    #[test]
    fn ocr_mode_excludes_the_flags_that_select_a_mode() {
        for flag in [
            "--force-ocr",
            "--no-force-ocr",
            "--disable-ocr",
            "--no-disable-ocr",
            "--ocr-scanned-pages",
        ] {
            assert_eq!(
                parse_exit_code(&["xberg", "extract", "a.txt", "--ocr-mode", "force", flag]),
                Some(2),
                "{flag}"
            );
        }
        assert_eq!(
            extract_overrides(&["--ocr-mode", "scanned-pages"]).ocr_mode,
            Some(commands::overrides::OcrModeArg::ScannedPages)
        );
    }

    #[cfg(feature = "ocr-surface")]
    #[test]
    fn should_hard_disable_ocr_when_extract_parses_no_ocr() {
        let cli = Cli::try_parse_from(["xberg", "extract", "scan.pdf", "--no-ocr", "--no-config-discovery"])
            .expect("clap should parse --no-ocr");

        let Commands::Extract {
            config: config_path,
            no_config_discovery,
            overrides,
            ..
        } = cli.command
        else {
            panic!("expected Commands::Extract");
        };
        let mut config = load_config(config_path, !no_config_discovery)
            .expect("built-in extraction config should load without discovery");
        overrides.apply(&mut config);

        assert!(
            config.ocr_mode.is_disabled(),
            "--no-ocr should hard-disable implicit OCR fallback"
        );
        assert!(config.ocr.is_none(), "--no-ocr should clear OCR backend settings");
    }

    #[cfg(feature = "ocr-surface")]
    #[test]
    fn should_map_ocr_tessdata_model_flag_onto_the_ocr_config() {
        let parse = |value: &str| {
            Cli::try_parse_from([
                "xberg",
                "extract",
                "scan.pdf",
                "--ocr",
                "--ocr-tessdata-model",
                value,
                "--no-config-discovery",
            ])
        };
        let cli = parse("best").expect("clap should parse --ocr-tessdata-model best");
        let Commands::Extract {
            config: config_path,
            no_config_discovery,
            overrides,
            ..
        } = cli.command
        else {
            panic!("expected Commands::Extract");
        };
        let mut config = load_config(config_path, !no_config_discovery)
            .expect("built-in extraction config should load without discovery");
        overrides.apply(&mut config);

        assert_eq!(config.effective_tessdata_model(), xberg::TessdataModel::Best);
        assert!(parse("fast").is_ok());
        assert!(parse("medium").is_err(), "an unknown model set must be rejected");
        assert!(parse("Best").is_err(), "values are lowercase, as in config files");
    }

    #[cfg(not(feature = "pdf-surface"))]
    #[test]
    fn non_pdf_profile_omits_pdf_overrides() {
        let args = command_arg_ids("extract");
        for unavailable in [
            "pdf_password",
            "pdf_extract_images",
            "pdf_extract_tables",
            "pdf_ocr_inline_images",
            "pdf_extract_metadata",
            "pdf_backend",
        ] {
            assert!(!args.iter().any(|id| id == unavailable));
        }
    }

    #[cfg(feature = "pdf-surface")]
    #[test]
    fn pdf_profile_exposes_pdf_overrides() {
        let args = command_arg_ids("extract");
        for required in [
            "pdf_password",
            "pdf_extract_images",
            "pdf_extract_tables",
            "pdf_extract_metadata",
            "pdf_backend",
        ] {
            assert!(args.iter().any(|id| id == required));
        }
        assert_eq!(
            args.iter().any(|id| id == "pdf_ocr_inline_images"),
            cfg!(feature = "ocr-surface")
        );
    }

    #[cfg(not(feature = "analysis"))]
    #[test]
    fn lean_profile_omits_analysis_overrides() {
        let args = command_arg_ids("extract");
        for unavailable in ["quality", "detect_language", "token_reduction"] {
            assert!(!args.iter().any(|id| id == unavailable));
        }
    }

    #[cfg(not(any(feature = "core-cli", feature = "analysis")))]
    #[test]
    fn lean_profile_omits_chunking_overrides() {
        let args = command_arg_ids("extract");
        for unavailable in ["chunk", "chunk_size", "chunk_overlap", "chunking_tokenizer"] {
            assert!(!args.iter().any(|id| id == unavailable));
        }
    }

    #[cfg(not(any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "paddle-ocr",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    )))]
    #[test]
    fn lean_profile_omits_warm_command() {
        let command = Cli::command();
        let cache = command.find_subcommand("cache").expect("cache command should exist");
        assert!(cache.find_subcommand("warm").is_none());
    }

    #[cfg(any(
        feature = "embeddings",
        feature = "layout-detection",
        feature = "paddle-ocr",
        feature = "tree-sitter",
        feature = "ner-onnx",
        feature = "classification-onnx",
        feature = "captioning-onnx",
        feature = "reranker",
        feature = "sparse-embeddings",
        feature = "late-interaction",
        feature = "transcription"
    ))]
    #[test]
    fn warm_capable_profile_exposes_warm_command() {
        let command = Cli::command();
        let cache = command.find_subcommand("cache").expect("cache command should exist");
        assert!(cache.find_subcommand("warm").is_some());
    }

    #[cfg(all(feature = "paddle-ocr", feature = "sceptre-ocr"))]
    #[test]
    fn classic_ocr_profile_exposes_seed_command_and_requires_a_nonempty_directory() {
        let command = Cli::command();
        let cache = command.find_subcommand("cache").expect("cache command should exist");
        assert!(cache.find_subcommand("seed-classic-ocr").is_some());

        let error = match Cli::try_parse_from(["xberg", "cache", "seed-classic-ocr", "--cache-dir", ""]) {
            Ok(_) => panic!("empty path must fail clap validation"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
    }
}

/// Regression coverage for issue #280: `commands/tree_sitter.rs` implemented
/// `download_command`/`list_command`/`cache_dir_command`/`clean_command` (and the
/// `--from-config` cascade in `resolve_pack_config`), but no `Commands` variant ever
/// invoked them, so the flag was unreachable from the command line. These tests parse
/// argv through clap directly (never shelling out to the built binary) to prove the
/// `tree-sitter` subcommand is registered and its arguments actually reach the enum
/// variants that main() matches on.
#[cfg(all(test, feature = "tree-sitter"))]
mod tree_sitter_cli_tests {
    use super::*;

    /// `Cli::command().debug_assert()` walks the entire clap command graph (including
    /// the newly-added `tree-sitter` subcommand) and panics on any structural error
    /// (duplicate ids, conflicting arg configuration, etc.). This is clap's own
    /// self-check and is the cheapest possible proof that `TreeSitterCommands` is
    /// wired into `Commands` without a definition error.
    #[test]
    fn cli_command_graph_is_structurally_valid() {
        Cli::command().debug_assert();
    }

    /// The regression this whole task exists to prevent: `tree_sitter.rs` was never
    /// declared in `commands/mod.rs`, and even after that fix, no subcommand invoked
    /// it, so `xberg tree-sitter --help` would have failed with clap's "unrecognized
    /// subcommand" error. Asserting the subcommand (and each of its four children) is
    /// discoverable via `find_subcommand` is the check that would have caught the
    /// original bug.
    #[test]
    fn tree_sitter_subcommand_and_its_children_are_registered() {
        let command = Cli::command();
        let tree_sitter = command
            .find_subcommand("tree-sitter")
            .expect("tree-sitter subcommand should be registered");
        for child in ["download", "list", "cache-dir", "clean"] {
            assert!(
                tree_sitter.find_subcommand(child).is_some(),
                "tree-sitter subcommand missing child: {child}"
            );
        }
    }

    /// `xberg tree-sitter download --from-config` must parse `from_config` as `true`
    /// while leaving CLI overrides such as `--cache-dir` intact alongside it, proving
    /// the parsed args are the exact values `Commands::TreeSitter`'s match arm forwards
    /// into `download_command` (which threads them into `resolve_pack_config`).
    #[test]
    fn should_parse_download_from_config_flag_with_explicit_cache_dir_override() {
        let cli = Cli::try_parse_from([
            "xberg",
            "tree-sitter",
            "download",
            "--from-config",
            "--cache-dir",
            "/tmp/xberg-grammars",
        ])
        .expect("clap should parse tree-sitter download --from-config --cache-dir");

        let Commands::TreeSitter { command } = cli.command else {
            panic!("expected Commands::TreeSitter");
        };
        let TreeSitterCommands::Download {
            languages,
            all,
            groups,
            cache_dir,
            from_config,
            format,
        } = command
        else {
            panic!("expected TreeSitterCommands::Download");
        };

        assert!(from_config);
        assert_eq!(cache_dir, Some(PathBuf::from("/tmp/xberg-grammars")));
        assert!(languages.is_empty());
        assert!(!all);
        assert_eq!(groups, None);
        assert_eq!(format, WireFormat::Text);
    }

    #[cfg(feature = "paddle-ocr")]
    #[test]
    fn should_parse_cache_warm_tessdata_model_and_language_filters() {
        let cli = Cli::try_parse_from([
            "xberg",
            "cache",
            "warm",
            "--tessdata-model",
            "fast,best",
            "--tessdata-languages",
            "eng,deu",
        ])
        .expect("clap should parse cache warm tessdata filters");

        let Commands::Cache {
            command:
                CacheCommands::Warm {
                    tessdata_model,
                    tessdata_languages,
                    ..
                },
        } = cli.command
        else {
            panic!("expected CacheCommands::Warm");
        };

        assert_eq!(
            tessdata_model,
            [
                commands::overrides::TessdataModelArg::Fast,
                commands::overrides::TessdataModelArg::Best
            ]
        );
        assert_eq!(tessdata_languages, ["eng", "deu"]);
    }

    #[cfg(all(
        any(feature = "ocr", feature = "paddle-ocr"),
        any(
            feature = "embeddings",
            feature = "layout-detection",
            feature = "paddle-ocr",
            feature = "tree-sitter"
        )
    ))]
    #[test]
    fn should_parse_cache_warm_tessdata_only_flag() {
        let parse = |extra: &[&str]| {
            let args = ["xberg", "cache", "warm"].into_iter().chain(extra.iter().copied());
            match Cli::try_parse_from(args).expect("clap should parse cache warm").command {
                Commands::Cache {
                    command: CacheCommands::Warm { tessdata_only, .. },
                } => tessdata_only,
                _ => panic!("expected CacheCommands::Warm"),
            }
        };
        assert!(parse(&["--tessdata-only", "--tessdata-languages", "deu,deu_latf"]));
        assert!(!parse(&["--tessdata-languages", "deu"]));
    }

    /// `--tessdata-only` skips every model family, so a flag that selects one is a mistake clap
    /// must reject rather than let the run succeed without fetching it.
    macro_rules! tessdata_only_conflicts_with {
        ($($name:ident: $feature:literal => [$($arg:literal),+]),+ $(,)?) => {$(
            #[cfg(all(any(feature = "ocr", feature = "paddle-ocr"), feature = $feature))]
            #[test]
            fn $name() {
                let args = ["xberg", "cache", "warm", "--tessdata-only", $($arg),+];
                let error = Cli::try_parse_from(args)
                    .err()
                    .expect("--tessdata-only with a model-selecting flag must be rejected");
                assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
                assert!(error.to_string().contains("--tessdata-only"), "{error}");
            }
        )+};
    }

    tessdata_only_conflicts_with! {
        should_reject_tessdata_only_with_all_embeddings: "embeddings" => ["--all-embeddings"],
        should_reject_tessdata_only_with_embedding_model: "embeddings" => ["--embedding-model", "balanced"],
        should_reject_tessdata_only_with_all_table_models: "layout-detection" => ["--all-table-models"],
        should_reject_tessdata_only_with_layout_model: "layout-detection" => ["--layout-model", "pp_doc_layout_v3"],
        should_reject_tessdata_only_with_all_grammars: "tree-sitter" => ["--all-grammars"],
        should_reject_tessdata_only_with_grammar_groups: "tree-sitter" => ["--grammar-groups", "web"],
        should_reject_tessdata_only_with_grammars: "tree-sitter" => ["--grammars", "go"],
        should_reject_tessdata_only_with_ner: "ner-onnx" => ["--ner"],
        should_reject_tessdata_only_with_ner_model: "ner-onnx" => ["--ner-model", "x"],
        should_reject_tessdata_only_with_all_ner_models: "ner-onnx" => ["--all-ner-models"],
        should_reject_tessdata_only_with_all_reranker_models: "reranker" => ["--all-reranker-models"],
        should_reject_tessdata_only_with_reranker_model: "reranker" => ["--reranker-model", "balanced"],
        should_reject_tessdata_only_with_all_sparse_models: "sparse-embeddings" => ["--all-sparse-embedding-models"],
        should_reject_tessdata_only_with_sparse_model: "sparse-embeddings" => ["--sparse-embedding-model", "splade"],
        should_reject_tessdata_only_with_all_late_models: "late-interaction" => ["--all-late-interaction-models"],
        should_reject_tessdata_only_with_late_model: "late-interaction" => ["--late-interaction-model", "colbert"],
        should_reject_tessdata_only_with_all_whisper_models: "transcription" => ["--all-whisper-models"],
        should_reject_tessdata_only_with_whisper_model: "transcription" => ["--whisper-model", "tiny"],
        should_reject_tessdata_only_with_captioning_model: "captioning-onnx" => ["--captioning-model", "x"],
        should_reject_tessdata_only_with_captioning_precision: "captioning-onnx" => ["--captioning-precision", "fp32"],
        should_reject_tessdata_only_with_captioning_backend: "captioning-onnx" => ["--captioning-backend", "onnx_cpu"],
        should_reject_tessdata_only_with_classification_model: "classification-onnx" => ["--classification-model", "x"],
        should_reject_tessdata_only_with_classification_precision: "classification-onnx" => ["--classification-precision", "quantized"],
        should_reject_tessdata_only_with_classification_backend: "classification-onnx" => ["--classification-backend", "onnx_cpu"],
    }

    #[cfg(all(
        any(feature = "ocr", feature = "paddle-ocr"),
        any(
            feature = "embeddings",
            feature = "layout-detection",
            feature = "paddle-ocr",
            feature = "tree-sitter"
        )
    ))]
    #[test]
    fn should_accept_tessdata_only_with_the_tessdata_filters() {
        Cli::try_parse_from([
            "xberg",
            "cache",
            "warm",
            "--tessdata-only",
            "--tessdata-model",
            "fast,best",
            "--tessdata-languages",
            "eng",
        ])
        .expect("--tessdata-only must stay compatible with the tessdata filters");
    }

    /// `xberg tree-sitter download go zig --groups web,systems` must parse the
    /// positional language names and the comma-delimited `--groups` list exactly,
    /// with `from_config` defaulting to `false` when the flag is absent.
    #[test]
    fn should_parse_download_languages_and_groups_without_from_config() {
        let cli = Cli::try_parse_from([
            "xberg",
            "tree-sitter",
            "download",
            "go",
            "zig",
            "--groups",
            "web,systems",
        ])
        .expect("clap should parse tree-sitter download with languages and --groups");

        let Commands::TreeSitter { command } = cli.command else {
            panic!("expected Commands::TreeSitter");
        };
        let TreeSitterCommands::Download {
            languages,
            groups,
            from_config,
            ..
        } = command
        else {
            panic!("expected TreeSitterCommands::Download");
        };

        assert_eq!(languages, vec!["go".to_string(), "zig".to_string()]);
        assert_eq!(groups, Some(vec!["web".to_string(), "systems".to_string()]));
        assert!(!from_config);
    }

    /// `xberg tree-sitter list --downloaded --filter py --format json` must parse
    /// exactly into `TreeSitterCommands::List`'s three fields.
    #[test]
    fn should_parse_list_subcommand_with_downloaded_and_filter() {
        let cli = Cli::try_parse_from([
            "xberg",
            "tree-sitter",
            "list",
            "--downloaded",
            "--filter",
            "py",
            "--format",
            "json",
        ])
        .expect("clap should parse tree-sitter list --downloaded --filter py --format json");

        let Commands::TreeSitter { command } = cli.command else {
            panic!("expected Commands::TreeSitter");
        };
        let TreeSitterCommands::List {
            downloaded,
            filter,
            format,
        } = command
        else {
            panic!("expected TreeSitterCommands::List");
        };

        assert!(downloaded);
        assert_eq!(filter, Some("py".to_string()));
        assert_eq!(format, WireFormat::Json);
    }

    /// `xberg tree-sitter cache-dir` must parse into `TreeSitterCommands::CacheDir`
    /// with the default text format.
    #[test]
    fn should_parse_cache_dir_subcommand() {
        let cli = Cli::try_parse_from(["xberg", "tree-sitter", "cache-dir"])
            .expect("clap should parse tree-sitter cache-dir");

        let Commands::TreeSitter { command } = cli.command else {
            panic!("expected Commands::TreeSitter");
        };
        assert!(matches!(
            command,
            TreeSitterCommands::CacheDir {
                format: WireFormat::Text
            }
        ));
    }

    /// `xberg tree-sitter clean --format toon` must parse into
    /// `TreeSitterCommands::Clean` carrying the requested format.
    #[test]
    fn should_parse_clean_subcommand_with_format_override() {
        let cli = Cli::try_parse_from(["xberg", "tree-sitter", "clean", "--format", "toon"])
            .expect("clap should parse tree-sitter clean --format toon");

        let Commands::TreeSitter { command } = cli.command else {
            panic!("expected Commands::TreeSitter");
        };
        assert!(matches!(
            command,
            TreeSitterCommands::Clean {
                format: WireFormat::Toon
            }
        ));
    }
}

#[cfg(all(test, feature = "ocr-surface"))]
mod tessdata_env_tests {
    use super::*;
    use xberg_child_test::{child_test_root, run_child_test};

    const CASE: &str = "XBERG_CLI_TESSDATA_ENV_CASE";
    const CHILD: &str = "tessdata_env_tests::extract_and_batch_read_the_tessdata_env_child";

    fn run_case(case: &str, value: &str) {
        run_child_test(CHILD, CASE, case, |command| {
            command
                .env_remove("XBERG_OCR_LANGUAGE")
                .env_remove("XBERG_OCR_BACKEND")
                .env("XBERG_OCR_TESSDATA_MODEL", value);
        });
    }

    #[test]
    fn extract_and_batch_apply_the_tessdata_env_below_the_flag() {
        run_case("env", "best");
    }

    #[test]
    fn extract_and_batch_reject_an_invalid_tessdata_env() {
        run_case("invalid", "medium");
    }

    fn resolved(args: &[&str]) -> Result<xberg::ExtractionConfig> {
        let cli = Cli::try_parse_from(args).expect("clap should parse the command");
        match cli.command {
            Commands::Extract {
                config: config_path,
                no_config_discovery,
                config_json,
                config_json_base64,
                overrides,
                ..
            }
            | Commands::Batch {
                config: config_path,
                no_config_discovery,
                config_json,
                config_json_base64,
                overrides,
                ..
            } => extraction_config(
                config_path,
                !no_config_discovery,
                config_json,
                config_json_base64,
                overrides,
            )
            .map(|(config, _)| config),
            _ => panic!("expected extract or batch"),
        }
    }

    #[test]
    fn concurrency_limits_come_from_the_file_then_inline_json_then_flags() {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = directory.path().join("xberg.toml");
        std::fs::write(&path, "[concurrency]\nmax_threads = 2\nmax_concurrent_ocr = 3\n").expect("write config");
        let path = path.to_str().expect("utf-8 path");

        let runtime = |extra: &[&str]| {
            let args = [&["xberg", "extract", "scan.pdf", "--config", path][..], extra].concat();
            let Commands::Extract {
                config,
                config_json,
                overrides,
                ..
            } = Cli::try_parse_from(args)
                .expect("clap should parse the command")
                .command
            else {
                panic!("expected Commands::Extract");
            };
            let (_, runtime) =
                extraction_config(config, false, config_json, None, overrides).expect("the config resolves");
            (runtime.max_threads, runtime.max_concurrent_ocr)
        };

        const INLINE: &str = r#"{"concurrency":{"max_threads":4}}"#;
        assert_eq!(runtime(&[]), (Some(2), Some(3)));
        assert_eq!(runtime(&["--config-json", INLINE]), (Some(4), Some(3)));
        assert_eq!(
            runtime(&["--config-json", INLINE, "--max-threads", "5"]),
            (Some(5), Some(3))
        );
    }

    #[test]
    fn extract_and_batch_cache_unless_told_otherwise() {
        let directory = tempfile::tempdir().expect("temp dir");
        let off = directory.path().join("off.toml");
        std::fs::write(&off, "use_cache = false\n").expect("write config");
        let silent = directory.path().join("silent.toml");
        std::fs::write(&silent, "strict_parse = true\n").expect("write config");
        let off = off.to_str().expect("utf-8 path");
        let silent = silent.to_str().expect("utf-8 path");

        const NO_FILE: &str = "--no-config-discovery";
        for command in ["extract", "batch"] {
            for (extra, use_cache) in [
                (&[NO_FILE] as &[&str], true),
                (&["--config", silent], true),
                (&["--config", off], false),
                (&[NO_FILE, "--no-cache"], false),
                (&[NO_FILE, "--config-json", r#"{"use_cache":false}"#], false),
                (&["--config", off, "--cache"], true),
            ] {
                let args = [&["xberg", command, "scan.pdf"][..], extra].concat();
                let config = resolved(&args).expect("the config resolves");
                assert_eq!(config.use_cache, use_cache, "{args:?}");
            }
        }
    }

    #[test]
    #[ignore = "run with an isolated environment by its parent test"]
    fn extract_and_batch_read_the_tessdata_env_child() {
        let Some(case) = child_test_root(CASE) else {
            return;
        };
        let commands: [&[&str]; 2] = [
            &["xberg", "extract", "scan.pdf", "--no-config-discovery"],
            &["xberg", "batch", "scan.pdf", "--no-config-discovery"],
        ];
        for args in commands {
            if case.to_str() == Some("invalid") {
                let error = resolved(args).expect_err("an invalid set must be rejected");
                assert!(format!("{error:#}").contains("XBERG_OCR_TESSDATA_MODEL"), "{error:#}");
                continue;
            }
            let config = resolved(args).expect("the config resolves");
            assert!(config.ocr.is_none(), "the environment never creates an ocr section");
            assert_eq!(config.tessdata_model, Some(xberg::TessdataModel::Best), "{args:?}");

            let with_flag = [args, &["--ocr-tessdata-model", "fast"]].concat();
            let config = resolved(&with_flag).expect("the config resolves");
            assert_eq!(
                config.effective_tessdata_model(),
                xberg::TessdataModel::Fast,
                "the flag beats the environment: {with_flag:?}"
            );

            let with_json = [args, &["--config-json", r#"{"tessdata_model":"fast"}"#]].concat();
            let config = resolved(&with_json).expect("the config resolves");
            assert_eq!(
                config.effective_tessdata_model(),
                xberg::TessdataModel::Best,
                "the environment beats the config: {with_json:?}"
            );
        }
    }
}

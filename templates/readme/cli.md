<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://cdn.jsdelivr.net/gh/xberg-io/assets@v1/banner/readme-banner-dark.svg">
    <img alt="Xberg" width="420" src="https://cdn.jsdelivr.net/gh/xberg-io/assets@v1/banner/readme-banner-light.svg">
  </picture>
</p>

# xberg-cli

[![Built with alef](https://img.shields.io/badge/built%20with-alef%20%D7%90-007ec6)](https://github.com/xberg-io/alef)

[![Docker](https://img.shields.io/badge/Docker-ghcr.io-007ec6?logo=docker&logoColor=white)](https://github.com/xberg-io/xberg/pkgs/container/xberg)
[![Helm chart](https://img.shields.io/badge/Helm-chart-007ec6?logo=helm&logoColor=white)](https://docs.xberg.io/guides/kubernetes/)

Command-line interface for the Xberg document intelligence library.

## Overview

This crate provides a production-ready CLI tool for document extraction, MIME type detection, batch processing, embeddings, chunking, and cache management. It exposes the core extraction capabilities of the Xberg Rust library through an easy-to-use command-line interface.

The Xberg engine registry lists 138 file formats across 169 file extensions, including PDF, DOCX, PPTX, XLSX, images, and HTML. Extractors depend on the CLI build. OCR is optional, and audio and video transcription requires a build with the `transcription` feature, which the Homebrew formula omits.

## Architecture

### Binary Structure

```text
Xberg Core Library (crates/xberg)
    |
Xberg CLI (crates/xberg-cli) <- This crate
    |
Command-line interface with configuration and caching
```

### Commands

| Command       | Description                                                                                            |
| ------------- | ------------------------------------------------------------------------------------------------------ |
| `extract`     | Extract text from a document                                                                           |
| `batch`       | Batch extract from multiple documents                                                                  |
| `detect`      | Detect MIME type of a file                                                                             |
| `formats`     | List all supported document formats                                                                    |
| `version`     | Show version information                                                                               |
| `cache`       | Cache management (stats, clear, warm, manifest)                                                        |
| `tree-sitter` | Manage code-intelligence grammar parsers (download, list, cache-dir, clean)                           |
| `doctor`      | Diagnose configured backends and runtime dependencies                                                 |
| `serve`       | Start the API server (requires `api` feature)                                                          |
| `mcp`         | Start the MCP server (requires `mcp` feature)                                                          |
| `api`         | API utilities (schema) (requires `api` feature)                                                        |
| `embed`       | Generate embeddings for text (requires `embeddings` feature)                                          |
| `chunk`       | Chunk text for processing                                                                                |
| `completions` | Generate shell completions                                                                               |

### Platform Support

The CLI is tested and officially supported on:

- Linux x86_64 (glibc and musl static)
- Linux aarch64 / ARM64 (glibc and musl static)
- macOS aarch64 (Apple Silicon)
- Windows x86_64

All platforms receive precompiled binaries through GitHub releases. Linux musl binaries are fully statically linked with zero runtime dependencies.

## Installation

### Install Script (Linux / macOS)

```bash
curl -fsSL https://raw.githubusercontent.com/xberg-io/xberg/main/scripts/install.sh | bash
```

### Homebrew

Homebrew 6.0+ requires explicit trust for third-party taps. Trust once, then install:

```bash
brew trust xberg-io/tap
brew install xberg-io/tap/xberg
```

### Scoop (Windows)

```powershell
scoop bucket add xberg https://github.com/xberg-io/scoop-bucket
scoop install xberg
```

### Cargo

```bash
cargo install xberg-cli
```

### Docker

```bash
docker pull ghcr.io/xberg-io/xberg-cli:latest
docker run -v $(pwd):/data ghcr.io/xberg-io/xberg-cli:latest extract /data/document.pdf
```

### From Source

```bash
cargo install --path crates/xberg-cli
```

Or via the workspace:

```bash
cargo build --release -p xberg-cli
```

### Platform-Specific Requirements

#### ONNX Runtime (for embeddings, layout detection and ONNX OCR)

No separate install is needed. `cargo install xberg-cli` links ONNX Runtime into the binary. The
Linux (glibc) and macOS release archives ship `libonnxruntime` next to the `xberg` binary instead,
and xberg loads it only the first time a model runs, so text-only extraction never loads it. The
Windows archive ships `onnxruntime.dll` next to `xberg.exe`. Keep
the library beside the binary when you move it, or set `ORT_DYLIB_PATH` to the absolute path of an
ONNX Runtime library (for example a GPU-enabled build from
<https://github.com/microsoft/onnxruntime/releases>).

#### OCR Support (Optional)

To enable optical character recognition for scanned documents:

- **macOS**: `brew install tesseract`
- **Ubuntu/Debian**: `sudo apt-get install tesseract-ocr`
- **Windows**: Download from [tesseract-ocr/tesseract](https://github.com/tesseract-ocr/tesseract)

## Quick Start

> The CLI is available for Linux (x86_64/aarch64), macOS (Apple Silicon), and Windows with consistent behavior across all platforms.

### Basic Text Extraction

```bash
# Extract text from a PDF
xberg extract document.pdf

# Extract with JSON output
xberg extract document.pdf --format json
```

### Extract with OCR

```bash
# Enable OCR for scanned documents
xberg extract scanned.pdf --ocr

# Force OCR even if text extraction succeeds
xberg extract mixed.pdf --force-ocr
```

### Batch Processing

```bash
# Process multiple documents in parallel
xberg batch *.pdf --format json

# Process with custom configuration
xberg batch documents/*.docx --config config.toml --format json
```

### MIME Type Detection

```bash
# Detect file type
xberg detect unknown-file

# JSON output
xberg detect unknown-file --format json
```

### Generate Embeddings (with `embeddings` feature)

```bash
# Embed a single text
xberg embed --text "hello world" --preset balanced

# Embed multiple texts
xberg embed --text "first" --text "second" --format json

# Read from stdin
echo "some text" | xberg embed --preset fast
```

### Chunk Text

```bash
# Chunk text from flag
xberg chunk --text "Long document content..." --chunk-size 512

# Chunk from stdin with overlap
echo "Long document content..." | xberg chunk --chunk-size 512 --chunk-overlap 64

# Use markdown-aware chunking
xberg chunk --text "# Heading\nContent..." --chunker-type markdown
```

### Cache Management

```bash
# View cache statistics
xberg cache stats

# Clear the cache
xberg cache clear --cache-dir /path/to/cache

# Pre-download all models
xberg cache warm

# Pre-download models including all embedding presets
xberg cache warm --all-embeddings

# Show model manifest (paths, checksums, sizes)
xberg cache manifest

# Seed the complete PaddleOCR and Sceptre catalog for offline use
xberg cache seed-classic-ocr --cache-dir /opt/xberg/ocr-models --format json
```

### Shell Completions

```bash
# Bash
eval "$(xberg completions bash)"

# Zsh
xberg completions zsh > ~/.zfunc/_xberg

# Fish
xberg completions fish | source
```

### API Server (with `api` feature)

```bash
# Start API server on localhost:8000
xberg serve

# Custom host and port; a host beyond loopback needs a token
XBERG_API_TOKEN="$(openssl rand -hex 32)" xberg serve --host 0.0.0.0 --port 3000

# With configuration file
xberg serve --config xberg.toml --host 127.0.0.1 --port 8080
```

### API Utilities (with `api` feature)

```bash
# Dump the OpenAPI 3.1 schema
xberg api schema
```

### MCP Server (with `mcp` feature)

```bash
# Start Model Context Protocol server (stdio transport)
xberg mcp

# With HTTP transport
xberg mcp --transport http --host 127.0.0.1 --port 8001

# With configuration file
xberg mcp --config xberg.toml
```

## Global Flags

| Flag                  | Description                                                                                                                        |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------- |
| `--log-level <LEVEL>` | Set log level (`trace`, `debug`, `info`, `warn`, `error`). Overrides `RUST_LOG` env var. |

## Configuration

The CLI supports configuration files in TOML, YAML, or JSON formats. Configuration can be:

1. **Explicit**: Passed via `--config /path/to/config.{toml,yaml,json}`
2. **Auto-discovered**: Searches for `xberg.{toml,yaml,yml,json}` in the current directory and its parents, up to the repository root or home directory, then in the user config directory
3. **Inline JSON**: Passed via `--config-json '{"ocr":{"backend":"tesseract"}}'`
4. **Base64 JSON**: Passed via `--config-json-base64 <BASE64>` (useful when shell quoting is tricky)
5. **Default**: Uses built-in defaults if no config found

Configuration precedence (highest to lowest):

1. Individual CLI flags (`--ocr`, `--chunk-size`, etc.)
2. Inline JSON config (`--config-json` or `--config-json-base64`)
3. Config file (`--config path.toml`)
4. Default values

### Example Configuration (TOML)

```toml
# Basic extraction settings
use_cache = true
enable_quality_processing = true
ocr_mode = { mode = "auto" }

# OCR configuration
[ocr]
backend = "tesseract"
language = "eng"

[ocr.tesseract_config]
enable_table_detection = true
psm = 6
min_confidence = 50.0

# Text chunking (useful for LLM processing)
[chunking]
max_size = 1000
overlap = 200

# PDF-specific options
[pdf_options]
extract_images = true
extract_metadata = true
passwords = []

# Language detection
[language_detection]
enabled = true
min_confidence = 0.8
detect_multiple = false

# Image extraction
[images]
extract_images = true
target_dpi = 300
max_image_dimension = 4096
auto_adjust_dpi = true
```

### Configuration Overrides

Command-line flags override configuration file settings:

```bash
# Override OCR setting from config
xberg extract document.pdf --config config.toml --no-ocr

# Override chunking settings
xberg extract long.pdf --chunk --chunk-size 2000 --chunk-overlap 400

# Disable cache despite config file
xberg extract document.pdf --no-cache

# Enable language detection
xberg extract multilingual.pdf --detect-language
```

## Command Reference

### extract

Extract text, tables, and metadata from a document.

```bash
xberg extract <PATH> [OPTIONS]
```

**Options:**

- `--config <PATH>`: Configuration file (TOML, YAML, or JSON)
- `--config-json <JSON>`: Inline JSON configuration
- `--config-json-base64 <BASE64>`: Base64-encoded JSON configuration
- `--mime-type <TYPE>`: MIME type hint (auto-detected if not provided)
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`

**Extraction override flags** (also available on `batch`):

| Flag                                   | Description                                                                                                |
| -------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `--ocr`, `--no-ocr`                  | Enable/disable OCR                                                                                         |
| `--ocr-backend <BACKEND>`              | OCR backend: `tesseract`, `paddle-ocr`, `sceptre`, `vlm`, or `candle-*`                                    |
| `--ocr-language <LANG>`                | OCR language code (e.g. `eng`, `fra`, `ch`)                                                                |
| `--ocr-auto-rotate`, `--no-ocr-auto-rotate`      | Auto-rotate images before OCR                                                                              |
| `--force-ocr`, `--no-force-ocr`            | Force OCR even if text extraction succeeds                                                                 |
| `--ocr-mode <MODE>`                    | When OCR runs: `auto`, `scanned-pages`, `force`, `disabled`; excludes the other OCR mode flags             |
| `--no-cache`, `--cache`             | Disable result caching                                                                                     |
| `--chunk`, `--no-chunk`                | Enable text chunking                                                                                       |
| `--chunk-size <SIZE>`                  | Maximum chunk size in characters (default: 1000)                                                           |
| `--chunk-overlap <SIZE>`               | Overlap between chunks in characters (default: 200)                                                        |
| `--chunking-tokenizer <MODEL>`         | Tokenizer model for token-based sizing (e.g. `Xenova/gpt-4o`)                                              |
| `--content-format <FORMAT>`            | Content format: `plain`, `markdown`, `djot`, `html`, `json`, `doc-tags`, `docx`, `pdf`                     |
| `--include-structure`, `--no-include-structure`    | Include hierarchical document structure                                                                    |
| `--quality`, `--no-quality`              | Enable quality post-processing                                                                             |
| `--detect-language`, `--no-detect-language`      | Enable language detection                                                                                  |
| `--layout`                             | Enable layout detection (RT-DETR v2) (enables with defaults, use `--no-layout` to disable)              |
| `--layout-confidence <FLOAT>`          | Layout confidence threshold (0.0 - 1.0)                                                                    |
| `--acceleration <PROVIDER>`            | ONNX execution provider: `auto`, `cpu`, `coreml`, `cuda`, `tensorrt`                                       |
| `--max-concurrent <N>`                 | Max parallel extractions in batch mode                                                                     |
| `--max-threads <N>`                    | Cap all internal thread pools                                                                              |
| `--max-concurrent-ocr <N>`             | Set concurrent Tesseract recognition sessions, not capped by `--max-threads`; fixed on first use           |
| `--extract-pages`, `--no-extract-pages`        | Extract pages as separate array                                                                            |
| `--page-markers`, `--no-page-markers`         | Insert page marker comments                                                                                |
| `--extract-images`, `--no-extract-images`       | Enable image extraction                                                                                    |
| `--target-dpi <DPI>`                   | Target DPI for images (36 - 2400)                                                                          |
| `--pdf-password <PASS>`                | Password for encrypted PDFs (repeatable)                                                                   |
| `--pdf-extract-images`, `--no-pdf-extract-images`   | Extract images from PDF pages                                                                              |
| `--pdf-extract-metadata`, `--no-pdf-extract-metadata` | Extract PDF metadata                                                                                       |
| `--token-reduction <LEVEL>`            | Token reduction: `off`, `light`, `moderate`, `aggressive`, `maximum`                                       |
| `--layout-table-model <MODEL>`         | Table structure model: `tatr`, `slanet_wired`, `slanet_wireless`, `slanet_plus`, `slanet_auto`, `disabled` |
| `--disable-ocr`, `--no-disable-ocr`          | Disable OCR entirely (even for images)                                                                     |
| `--cache-namespace <NAMESPACE>`        | Cache namespace for tenant isolation                                                                       |
| `--cache-ttl-secs <SECONDS>`           | Per-request cache TTL in seconds (0 = skip cache)                                                          |
| `--msg-codepage <CODE>`                | Windows codepage fallback for MSG files                                                                    |
| `--ocr-no-cache`, `--ocr-cache`        | Bypass or use the on-disk OCR result cache                                                                 |
| `--ocr-scanned-pages`                  | Also OCR pages that look like scans                                                                        |
| `--strict-parse`, `--no-strict-parse`  | Fail on unparseable input, or fall back to plain text with a warning                                       |
| `--pdf-extract-tables`, `--no-pdf-extract-tables` | Extract tables from PDF (on by default)                                                                    |
| `--pdf-ocr-inline-images`, `--no-pdf-ocr-inline-images` | OCR extracted inline images                                                                                |
| `--spreadsheet-final-view`, `--no-spreadsheet-final-view` | For XLS/XLSX, what a reader sees, or the raw saved cells                                                   |
| `--api-key-file <PATH>`                | File holding the default key of LLM-backed features                                                        |

**Examples:**

```bash
# Simple extraction
xberg extract invoice.pdf

# With configuration and JSON output
xberg extract document.pdf --config config.toml --format json

# With chunking for LLM processing
xberg extract report.pdf --chunk --chunk-size 2000

# With OCR for scanned document
xberg extract scanned.pdf --ocr --format json

# Markdown output with page markers
xberg extract report.pdf --content-format markdown --page-markers

# Layout-aware extraction with GPU acceleration
xberg extract document.pdf --layout --content-format markdown --acceleration coreml

# GPU-accelerated extraction
xberg extract scanned.pdf --ocr --acceleration coreml
```

### batch

Process multiple documents in parallel.

```bash
xberg batch <PATHS>... [OPTIONS]
```

**Options:**

- `--config <PATH>`: Configuration file (TOML, YAML, or JSON)
- `--config-json <JSON>`: Inline JSON configuration
- `--config-json-base64 <BASE64>`: Base64-encoded JSON configuration
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`
- `--output-dir <DIR>`: Write one file per extracted document into an existing directory
- `--image-dir <DIR>`: Existing directory for extracted images (text and TOON output)
- `--file-configs <PATH>`: JSON file mapping per-file extraction overrides
- All extraction override flags (see `extract` above)

**Examples:**

```bash
# Batch process multiple files
xberg batch doc1.pdf doc2.docx doc3.xlsx

# With glob patterns
xberg batch *.pdf *.docx

# With custom configuration
xberg batch documents/* --config batch-config.toml --format json

# With OCR and concurrency limit
xberg batch scanned/*.pdf --ocr --max-concurrent 4 --format json

# Per-file overrides
xberg batch doc1.pdf doc2.pdf --file-configs overrides.json
```

### detect

Identify the MIME type of a file.

```bash
xberg detect <PATH> [OPTIONS]
```

**Options:**

- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`

**Examples:**

```bash
# Simple detection
xberg detect unknown-file

# JSON output
xberg detect mystery.bin --format json
```

### formats

List all supported document formats.

```bash
xberg formats [OPTIONS]
```

**Options:**

- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`

**Examples:**

```bash
# List formats as table
xberg formats

# JSON output for tooling
xberg formats --format json
```

### cache

Manage extraction result cache and model downloads.

```bash
xberg cache <COMMAND> [OPTIONS]
```

**Subcommands:**

#### stats

Show cache statistics.

```bash
xberg cache stats [--cache-dir <DIR>] [--format <FORMAT>]
```

**Options:**

- `--cache-dir <DIR>`: Cache base directory (default: `XBERG_CACHE_DIR`, else the platform cache directory for xberg)
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`

#### clear

Clear the cache.

```bash
xberg cache clear [--cache-dir <DIR>] [--format <FORMAT>]
```

**Options:**

- `--cache-dir <DIR>`: Cache base directory (default: `XBERG_CACHE_DIR`, else the platform cache directory for xberg)
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`

#### warm

Pre-download all models (OCR, layout detection, and optionally embeddings).

```bash
xberg cache warm [--cache-dir <DIR>] [--format <FORMAT>] [--all-embeddings] [--embedding-model <PRESET>]
```

**Options:**

- `--cache-dir <DIR>`: Xberg cache directory, and the Hugging Face cache root for HF models. Without it, the base is `XBERG_CACHE_DIR`, else the platform cache directory for xberg, and HF models follow `HF_HUB_CACHE`, `HF_HOME` and platform defaults.
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`
- `--all-embeddings`: Download all 4 embedding model presets (fast, balanced, quality, multilingual)
- `--embedding-model <PRESET>`: Download a specific embedding model preset

#### manifest

Output model manifest (expected model files, checksums, sizes).

```bash
xberg cache manifest [--format <FORMAT>]
```

**Options:**

- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `json`

#### seed-classic-ocr

Download and SHA-256 verify the complete pinned PaddleOCR and Sceptre model catalog. The deterministic manifest on
stdout is suitable for container build stages and offline deployment audits.

```bash
xberg cache seed-classic-ocr --cache-dir <DIR> [--format <FORMAT>]
```

**Options:**

- `--cache-dir <DIR>`: Required, non-empty dedicated Hugging Face cache root to populate
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `json`

**Examples:**

```bash
# View cache statistics
xberg cache stats

# Clear cache with custom directory
xberg cache clear --cache-dir ~/.xberg-cache

# Pre-download all models for offline/container use
xberg cache warm

# Also download embedding models
xberg cache warm --all-embeddings

# Download only the fast embedding model
xberg cache warm --embedding-model fast

# Get model manifest as JSON
xberg cache manifest

# Seed every classic OCR model into a dedicated image layer
xberg cache seed-classic-ocr --cache-dir /opt/xberg/ocr-models --format json
```

### tree-sitter (requires `tree-sitter` feature)

Manage code-intelligence grammar parsers.

```bash
xberg tree-sitter download python rust go
xberg tree-sitter download --groups web,systems
xberg tree-sitter download --from-config
xberg tree-sitter list --downloaded
xberg tree-sitter cache-dir
xberg tree-sitter clean
```

All subcommands accept `--format text|json|toon`. `download` also accepts `--all`, `--groups`,
`--cache-dir`, and `--from-config`.

### doctor

Probe configured OCR, model, cache, and runtime backends before extraction.

```bash
xberg doctor
xberg doctor --format json
xberg doctor --clean
```

Use `--config <PATH>` to inspect an explicit config. `--clean` removes stray files only from
Xberg-owned cache directories.

### serve (requires `api` feature)

Start the REST API server.

```bash
xberg serve [OPTIONS]
```

**Options:**

- `-H, --host <HOST>`: Host to bind to (default: `127.0.0.1`)
- `-p, --port <PORT>`: Port to bind to (default: `8000`)
- `--warm <FAMILIES>`: Model families (`layout`, `embeddings`) to load before `GET /ready` answers 200; overrides `XBERG_WARM`
- `--config <PATH>`: Configuration file (TOML, YAML, or JSON)

**Examples:**

```bash
# Default: localhost:8000
xberg serve

# Public access on port 3000, protected by a token
XBERG_API_TOKEN="$(openssl rand -hex 32)" xberg serve --host 0.0.0.0 --port 3000

# With custom configuration
xberg serve --config server-config.toml --port 8080
```

### mcp (requires `mcp` feature)

Start the Model Context Protocol server.

```bash
xberg mcp [OPTIONS]
```

**Options:**

- `--config <PATH>`: Configuration file (TOML, YAML, or JSON)
- `--transport <MODE>`: Transport mode: `stdio` (default) or `http`
- `--host <HOST>`: HTTP host (only for `--transport http`, default: `127.0.0.1`)
- `--port <PORT>`: HTTP port (only for `--transport http`, default: `8001`)
- `--allowed-host <HOST>`: Extra `Host` header value the HTTP transport accepts (repeatable)

**Examples:**

```bash
# Start MCP server (stdio, for editor integration)
xberg mcp

# HTTP transport for remote access
# A host beyond loopback needs a token
export XBERG_API_TOKEN="$(openssl rand -hex 32)"
xberg mcp --transport http --host 0.0.0.0 --port 8001

# With custom configuration
xberg mcp --config mcp-config.toml
```

### api (requires `api` feature)

API utility commands.

#### schema

Output the full OpenAPI 3.1 specification as JSON.

```bash
xberg api schema
```

**Examples:**

```bash
# Dump OpenAPI spec to file
xberg api schema > openapi.json

# Pipe to jq for inspection
xberg api schema | jq '.paths | keys'
```

### embed (requires `embeddings` feature)

Generate vector embeddings for text.

```bash
xberg embed [OPTIONS]
```

**Options:**

- `--text <TEXT>`: Text to embed (repeatable for batch embedding; reads from stdin if omitted)
- `--preset <PRESET>`: Embedding preset (`fast`, `balanced`, `quality`, `multilingual`), default: `balanced`
- `--provider <PROVIDER>`: `local` (ONNX preset, default) or `llm`
- `--model <MODEL>`: LLM embedding model, required with `--provider llm`
- `--api-key-file <PATH>`: File holding the LLM provider key; without it `XBERG_LLM_API_KEY` is used
- `--timeout-secs <N>`: Time limit of the embedding call (default: `60`, `0` for none)
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `json`

**Examples:**

```bash
# Embed a single text
xberg embed --text "hello world"

# Batch embed multiple texts
xberg embed --text "first" --text "second"

# Use a specific preset
xberg embed --text "bonjour" --preset multilingual

# Read from stdin
cat document.txt | xberg embed --preset fast
```

### chunk

Chunk text for processing (useful for LLM context windows).

```bash
xberg chunk [OPTIONS]
```

**Options:**

- `--text <TEXT>`: Text to chunk (reads from stdin if omitted)
- `--config <PATH>`: Configuration file (TOML, YAML, or JSON)
- `--chunk-size <SIZE>`: Chunk size in characters
- `--chunk-overlap <SIZE>`: Chunk overlap in characters
- `--chunker-type <TYPE>`: Chunker type: `text` (default), `markdown`, `yaml`, or `semantic`
- `--chunking-tokenizer <MODEL>`: Tokenizer model for token-based sizing (e.g. `Xenova/gpt-4o`)
- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `json`

**Examples:**

```bash
# Chunk text with defaults
xberg chunk --text "Long document content here..."

# Custom chunk size and overlap
xberg chunk --text "..." --chunk-size 512 --chunk-overlap 64

# Markdown-aware chunking
xberg chunk --text "# Title\nContent..." --chunker-type markdown

# Token-based chunking with specific tokenizer
xberg chunk --text "..." --chunking-tokenizer "Xenova/gpt-4o"

# Read from stdin
cat long-document.txt | xberg chunk --chunk-size 1000
```

### completions

Generate shell completion scripts.

```bash
xberg completions <SHELL>
```

**Supported shells:** `bash`, `zsh`, `fish`, `elvish`, `powershell`

**Examples:**

```bash
# Bash (add to .bashrc)
eval "$(xberg completions bash)"

# Zsh (add to fpath)
xberg completions zsh > ~/.zfunc/_xberg

# Fish
xberg completions fish | source

# PowerShell
xberg completions powershell | Out-String | Invoke-Expression
```

### version

Show version information.

```bash
xberg version [--format <FORMAT>]
```

**Options:**

- `--format <FORMAT>`: Output format (`text`, `json`, or `toon`), default: `text`

**Examples:**

```bash
# Display version
xberg version

# JSON output
xberg version --format json
```

## Output Formats

### Text Format

The default human-readable format:

```bash
xberg extract document.pdf
# Output:
# Document content here...
```

### JSON Format

For programmatic integration:

```bash
xberg extract document.pdf --format json
# Output:
# {
#   "result": {
#     "content": "Document content...",
#     "mime_type": "application/pdf",
#     "metadata": { "title": "...", "author": "..." },
#     "tables": [{ "cells": [...], "page_number": 0 }]
#   },
#   "extraction_time_ms": 12.5,
#   "peak_memory_bytes": 52428800
# }
```

## Supported File Formats

| Category      | Formats                                                  |
| ------------- | -------------------------------------------------------- |
| **Documents** | PDF, DOCX, DOC, PPTX, PPT, XLSX, XLS, ODT, ODP, ODS, RTF |
| **Images**    | PNG, JPEG, JPG, WEBP, BMP, TIFF, GIF                     |
| **Web**       | HTML, XHTML, XML                                         |
| **Text**      | TXT, MD, CSV, TSV, JSON, YAML, TOML                      |
| **Email**     | EML, MSG                                                 |
| **Archives**  | ZIP, TAR, 7Z                                             |
| **Other**     | 30+ additional formats                                   |

## Exit Codes

- `0`: Successful execution
- `Non-zero`: Error occurred (check stderr for details)

## Logging

Control logging verbosity with the `--log-level` flag or `RUST_LOG` environment variable:

```bash
# Using --log-level flag (overrides RUST_LOG)
xberg --log-level debug extract document.pdf
xberg --log-level warn batch *.pdf

# Using RUST_LOG environment variable
RUST_LOG=info xberg extract document.pdf
RUST_LOG=debug xberg extract document.pdf
RUST_LOG=warn xberg extract document.pdf

# Show logs from specific modules
RUST_LOG=xberg=debug xberg extract document.pdf
```

## Performance Tips

1. **Use batch processing** for multiple files instead of sequential extraction:

   ```bash
   xberg batch *.pdf  # Parallel processing
   ```

2. **Enable caching** to avoid reprocessing the same documents:

   ```bash
   # extract and batch cache results unless the config file or --no-cache turns it off
   xberg extract document.pdf
   ```

3. **Use appropriate chunk sizes** for LLM processing:

   ```bash
   xberg extract long.pdf --chunk --chunk-size 2000
   ```

4. **Tune OCR settings** for better performance:

   ```bash
   xberg extract scanned.pdf --ocr
   # Adjust tesseract_config in configuration file for optimization
   ```

5. **Monitor cache size** and clear when needed:

   ```bash
   xberg cache stats
   xberg cache clear
   ```

6. **Pre-warm models** for containerized deployments:

   ```bash
   xberg cache warm --all-embeddings
   ```

7. **Use hardware acceleration** when available:

   ```bash
   xberg extract scanned.pdf --ocr --acceleration coreml  # macOS
   xberg extract scanned.pdf --ocr --acceleration cuda    # NVIDIA GPU
   ```

## Features

### Default Features

`cargo install xberg-cli` enables the document formats, OCR (Tesseract, PaddleOCR, Sceptre and the Candle VLM
backends), embeddings, layout detection, token-based chunking, tree-sitter code intelligence, URL ingestion, LLM
integration (`liter-llm`), analysis and redaction.

### Optional Features

The main opt-ins are:

- **`api`**: REST API server (`xberg serve`) and API utilities (`xberg api schema`)
- **`mcp`**: Model Context Protocol server (`xberg mcp`); `mcp-http` adds its HTTP transport
- **`transcription`**: Audio transcription

**`all`** adds to the default features: `api`, `api-compat`, `mcp`, `mcp-http`, `transcription`, NER (`ner-onnx`,
`ner-llm`), summarization (`summarization`, `summarization-llm`), `classification`, `captioning` and the pdfium PDF
backend (which needs a `libpdfium` at run time).

### Building with Features

```bash
# Build with all features
cargo build --release -p xberg-cli --features all

# Add specific features to the default ones
cargo build --release -p xberg-cli --features api,mcp,transcription
```

## Troubleshooting

### File Not Found Error

Ensure the file path is correct and the file is readable:

```bash
# Check if file exists
ls -l /path/to/document.pdf

# Try with absolute path
xberg extract /absolute/path/to/document.pdf
```

### OCR Not Working

Verify Tesseract is installed:

```bash
tesseract --version

# If not found:
# macOS: brew install tesseract
# Ubuntu: sudo apt-get install tesseract-ocr
# Windows: Download from https://github.com/tesseract-ocr/tesseract
```

### Configuration File Not Found

Check that the configuration file has the correct format and location:

```bash
# Use explicit path
xberg extract document.pdf --config /absolute/path/to/config.toml

# Or place xberg.toml in current directory
ls -l xberg.toml
```

### Out of Memory with Large Files

Use chunking to reduce memory usage:

```bash
xberg extract large-document.pdf --chunk --chunk-size 1000
```

### Cache Directory Permissions

Ensure write access to the cache directory:

```bash
# Check permissions of XBERG_CACHE_DIR, else the platform cache directory for xberg
ls -ld "${XBERG_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/xberg}"   # Linux
ls -ld "${XBERG_CACHE_DIR:-$HOME/Library/Caches/xberg}"              # macOS

# Or use a custom directory with appropriate permissions
XBERG_CACHE_DIR=/tmp/xberg-cache xberg extract document.pdf
```

## Key Files

- `src/main.rs`: CLI implementation with command definitions and argument parsing
- `src/commands/overrides.rs`: Extraction override flags (OCR, chunking, layout, acceleration, etc.)
- `Cargo.toml`: Package metadata and dependencies

## Building

### Development Build

```bash
cargo build -p xberg-cli
```

### Release Build

```bash
cargo build --release -p xberg-cli
```

### With All Features

```bash
cargo build --release -p xberg-cli --features all
```

## Testing

```bash
# Run CLI tests
cargo test -p xberg-cli

# With logging
RUST_LOG=debug cargo test -p xberg-cli -- --nocapture
```

## Performance Characteristics

- **Single file extraction**: Typically 10-100ms depending on file size and format
- **Batch processing**: Near-linear scaling with 8 concurrent extractions by default
- **OCR processing**: 100-500ms per page depending on image quality and language
- **Caching**: Sub-millisecond retrieval for cached results

## References

- **Xberg Core**: `../xberg/`
- **Main Documentation**: <https://docs.xberg.io>
- **GitHub Repository**: <https://github.com/xberg-io/xberg>
- **Configuration Guide**: See example configuration sections above

## Contributing

We welcome contributions! Please see the main Xberg repository for contribution guidelines.

## License

MIT License (MIT)

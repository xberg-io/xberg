<!--
AI-RULEZ :: GENERATED FILE — DO NOT EDIT
Content-Hash: blake3:5c2a221c5247e2673aa0efe58b8bb20a58e9c4c6168431e954740e7eaac80f32
Source-Hash: blake3:e28224e5e6a6e437ba8a07c9e533ed0ae35d05f146cd16fc3da68656ad6d04ae
Schema-Version: v1
-->

# Xberg CLI Reference

Comprehensive command-line interface for the Xberg document intelligence library.

## Installation

```bash
brew install xberg-io/tap/xberg
```

Or download a pre-built binary from the [latest GitHub Release](https://github.com/xberg-io/xberg/releases/latest), or build from source:

```bash
cargo install xberg-cli
```

## Commands

### extract

Extract text and structure from a single document.

```bash
xberg extract <uri> [FLAGS]
```

## Positional Arguments

- `<uri>` — Local path or `file://` URI. Use `--url <URL>` for an HTTP(S) document or `--stdin` to read bytes from
  standard input instead.

## Flags

On/off flags take no value: use `--x` or `--no-x`.

- `-c, --config <path>` — Path to config file (TOML, YAML, or JSON). Auto-discovers `xberg.{toml,yaml,yml,json}` in the current directory and its parents, up to the repository root or home directory, if omitted.
- `--no-config-discovery` — Skip config discovery and start from built-in defaults.
- `--config-json <json>` — Inline JSON configuration (merged after config file, before CLI flags).
- `--config-json-base64 <base64>` — Base64-encoded JSON configuration.
- `--pdf-page-limit <n>` — Process only the first `n` pages of a PDF.
- `-m, --mime-type <type>` — MIME type hint (auto-detected if not provided).
- `-f, --format <text|json|toon>` — CLI output format (default: `text`). Controls how results display, not extraction content format.
- `--content-format <plain|markdown|djot|html|json|doc-tags|docx|pdf>` — Extraction content format (default: `markdown`). `docx` and `pdf` are binary: write them with `-o` or redirect stdout.
- `--ocr`, `--no-ocr` — Enable or disable OCR.
- `--ocr-mode <auto|scanned-pages|force|disabled>` — When OCR runs; excludes `--force-ocr`, `--disable-ocr` and `--ocr-scanned-pages`.
- `--ocr-backend <BACKEND>` — OCR backend: `tesseract`, `paddle-ocr`, `sceptre`, `vlm`, `candle-trocr`, `candle-paddleocr-vl`, `candle-glm-ocr`, `candle-deepseek-ocr`.
- `--ocr-language <LANG>` — OCR language code.
- `--ocr-auto-rotate`, `--no-ocr-auto-rotate` — Auto-rotate images before OCR.
- `--force-ocr`, `--no-force-ocr` — Force OCR even if text extraction succeeds.
- `--disable-ocr`, `--no-disable-ocr` — Disable OCR entirely (even for images).
- `--ocr-no-cache`, `--ocr-cache` — Bypass or use the on-disk OCR result cache.
- `--ocr-scanned-pages` — Also OCR pages that look like scans. `--scanned-min-confidence <float>` sets the threshold.
- `--api-key-file <path>` — File holding the default key of LLM-backed features.
- `--strict-parse`, `--no-strict-parse` — Fail on unparseable input, or fall back to plain text with a warning.
- `--no-cache`, `--cache` — Disable or enable caching. `extract` and `batch` cache by default, unless the config file sets `use_cache`.
- `--chunk`, `--no-chunk` — Enable text chunking.
- `--chunk-size <n>` — Chunk size in characters.
- `--chunk-overlap <n>` — Chunk overlap in characters.
- `--chunking-tokenizer <model>` — Tokenizer model for token-based sizing.
- `--include-structure`, `--no-include-structure` — Include hierarchical document structure.
- `--quality`, `--no-quality` — Enable quality processing.
- `--detect-language`, `--no-detect-language` — Enable language detection.
- `--layout`, `--no-layout` — Enable or disable layout detection (RT-DETR v2).
- `--layout-confidence <float>` — Layout confidence threshold (0.0-1.0).
- `--layout-table-model <model>` — Table structure model: `tatr`, `slanet_wired`, `slanet_wireless`, `slanet_plus`, `slanet_auto`, `disabled`.
- `--acceleration <provider>` — ONNX execution provider: `auto`, `cpu`, `coreml`, `cuda`, `tensorrt`.
- `--extract-pages`, `--no-extract-pages` — Extract pages as separate array.
- `--page-markers`, `--no-page-markers` — Insert page marker comments.
- `--extract-images`, `--no-extract-images` — Enable image extraction.
- `--image-dir <dir>` — Existing directory for extracted images (text and TOON output).
- `-o, --output <file>` — Write the extracted document to a new file (`extract` only).
- `--target-dpi <n>` — Target DPI for images (36-2400).
- `--pdf-password <pass>` — Password for encrypted PDFs (repeatable).
- `--pdf-extract-images`, `--no-pdf-extract-images` — Extract images from PDF pages.
- `--pdf-extract-tables`, `--no-pdf-extract-tables` — Extract tables from PDF (on by default).
- `--pdf-ocr-inline-images`, `--no-pdf-ocr-inline-images` — OCR extracted inline images and add the text to the document.
- `--spreadsheet-final-view`, `--no-spreadsheet-final-view` — For XLS/XLSX, extract what a reader sees in the saved workbook, or the raw saved cells.
- `--pdf-extract-metadata`, `--no-pdf-extract-metadata` — Extract PDF metadata.
- `--token-reduction <level>` — Token reduction: `off`, `light`, `moderate`, `aggressive`, `maximum`.
- `--msg-codepage <n>` — Windows codepage fallback for MSG files.
- `--max-concurrent <n>` — Max parallel extractions in batch mode.
- `--max-threads <n>` — Cap all internal thread pools. Overrides `[concurrency] max_threads`.
- `--max-concurrent-ocr <n>` — Set concurrent Tesseract recognition sessions, not capped by `--max-threads`. Overrides `[concurrency] max_concurrent_ocr`.
- `--cache-namespace <name>` — Cache namespace for tenant isolation.
- `--cache-ttl-secs <n>` — Per-request cache TTL in seconds.

## Examples

```bash
# Extract with default settings
xberg extract document.pdf

# Extract with OCR enabled
xberg extract scanned.pdf --ocr

# Extract with specific content format
xberg extract doc.docx --content-format markdown

# Extract with inline JSON config
xberg extract file.pdf --config-json '{"ocr":{"backend":"tesseract"}}'

# Extract with base64-encoded config
xberg extract file.pdf --config-json-base64 eyJvY3IiOnsiYmFja2VuZCI6InRlc3NlcmFjdCJ9fQ==

# Extract and output as JSON
xberg extract doc.pdf --format json

# Extract with chunking
xberg extract large-doc.pdf --chunk --chunk-size 2000 --chunk-overlap 200

# Layout-aware markdown extraction
xberg extract document.pdf --layout --content-format markdown

# With custom confidence threshold
xberg extract document.pdf --layout-confidence 0.7 --content-format markdown
```

### batch

Batch extract from multiple documents in parallel.

```bash
xberg batch <paths...> [FLAGS]
```

## Positional Arguments

- `<paths...>` — One or more document file paths

## Flags

- `-c, --config <path>` — Path to config file (TOML, YAML, or JSON). Auto-discovers `xberg.{toml,yaml,yml,json}` in the current directory and its parents, up to the repository root or home directory, if omitted.
- `--no-config-discovery` — Skip config discovery and start from built-in defaults.
- `--config-json <json>` — Inline JSON configuration (merged after config file, before CLI flags).
- `--config-json-base64 <base64>` — Base64-encoded JSON configuration.
- `--input <file>`, `--input-format <json|jsonl>` — Read the batch inputs from a manifest.
- `--file-configs <file>` — JSON object mapping file paths to per-file config overrides.
- `--stream` — Write results as they finish. With `--format json` the output is JSON Lines; TOON is not supported.
- `-f, --format <text|json|toon>` — CLI output format (default: `text`). Controls how results display, not extraction content format.
- `--output-dir <dir>` — Write one file per extracted document into an existing directory.
- `--image-dir <dir>` — Existing directory for extracted images (text and TOON output).
- All extraction override flags from `extract` are also supported (e.g., `--content-format`, `--ocr`, `--layout`, `--force-ocr`, `--no-cache`, `--quality`, `--acceleration`, etc.). See the `extract` command flags for the full list.

## Notes

- Like `extract`, `batch` defaults to text output; pass `--format json` for the envelope.
- Does not support the `--mime-type` flag (it is specific to the `extract` command).

## Examples

```bash
# Batch extract multiple PDFs
xberg batch document1.pdf document2.pdf document3.pdf

# Batch extract with glob patterns (shell expansion)
xberg batch *.pdf

# Batch extract with plain-text content
xberg batch doc1.pdf doc2.pdf --content-format plain

# Batch extract with OCR
xberg batch scanned*.pdf --ocr

# Batch extract with text output format
xberg batch files*.docx --format text
```

### detect

Identify MIME type of a file.

```bash
xberg detect <path> [FLAGS]
```

## Positional Arguments

- `<path>` — Path to the file

## Flags

- `-f, --format <text|json|toon>` — Output format (default: `text`)

## Examples

```bash
# Detect MIME type (text output)
xberg detect unknown-file.bin

# Detect MIME type (JSON output)
xberg detect file.xyz --format json
```

### version

Display version information.

```bash
xberg version [FLAGS]
```

## Flags

- `-f, --format <text|json|toon>` — Output format (default: `text`)

## Examples

```bash
# Show version as text
xberg version

# Show version as JSON
xberg version --format json
```

### doctor

Report which backends and models are usable on this host.

```bash
xberg doctor [-c <path>] [--no-config-discovery] [--format json] [--clean]
```

### formats

List the supported document formats.

```bash
xberg formats [--format json]
```

### chunk

Split text from `--text` or stdin into chunks. Flags: `--chunk-size`, `--chunk-overlap`,
`--chunker-type <text|markdown|yaml|semantic>`, `--chunking-tokenizer`, `--topic-threshold`, `-c`, `--format`.

### embed

Embed text from `--text` (repeatable) or stdin. Flags: `--preset`, `--provider <local|llm>`, `--model`,
`--api-key-file`, `--timeout-secs` (default 60, `0` for no limit), `--format`.

### api schema

Print the OpenAPI schema of the REST API: `xberg api schema`.

### completions

Print a shell completion script: `xberg completions <bash|zsh|fish|...>`.

### cache

Manage the extraction cache and model downloads.

#### cache stats

Display cache statistics.

```bash
xberg cache stats [FLAGS]
```

##### Flags

- `--cache-dir <path>` — Cache base directory (default: `XBERG_CACHE_DIR`, else the platform cache directory for xberg)
- `-f, --format <text|json|toon>` — Output format (default: `text`)

##### Examples

```bash
# Show cache stats
xberg cache stats

# Show cache stats as JSON
xberg cache stats --format json

# Show stats for specific cache directory
xberg cache stats --cache-dir /tmp/my-cache
```

#### cache clear

Clear all cached extractions.

```bash
xberg cache clear [FLAGS]
```

##### Flags

- `--cache-dir <path>` — Cache base directory (default: `XBERG_CACHE_DIR`, else the platform cache directory for xberg)
- `-f, --format <text|json|toon>` — Output format (default: `text`)

##### Examples

```bash
# Clear cache
xberg cache clear

# Clear specific cache directory
xberg cache clear --cache-dir /tmp/my-cache
```

#### cache manifest

List the pinned model files (paths, SHA-256 checksums, sizes): `xberg cache manifest [--format <json|text|toon>]`
(default: `json`).

#### cache warm

Download model files before first use, for offline and container setups.

```bash
xberg cache warm [FLAGS]
```

##### Flags

Which flags exist depends on the features in the build.

- `-c, --cache-dir <path>` — Xberg cache directory; for Hugging Face models, an explicit Hugging Face cache root
- `-f, --format <text|json|toon>` — Output format (default: `text`)
- `--all-embeddings`, `--embedding-model <preset>` — Embedding model presets
- `--all-table-models` — All table structure models, including the SLANeXT variants (~730MB)
- `--layout-model <name>` — Also download this layout model: `rt_detr` (always included), `pp_doc_layout_v3` or `pp_doc_layout_v4`
- `--all-grammars`, `--grammar-groups <list>`, `--grammars <list>` — Tree-sitter grammars (comma-separated lists)
- `--ner`, `--ner-model <model>`, `--all-ner-models` — GLiNER NER models
- `--reranker-model <preset>`, `--all-reranker-models` — reranker models
- `--sparse-embedding-model <preset>`, `--all-sparse-embedding-models` — sparse embedding models
- `--late-interaction-model <preset>`, `--all-late-interaction-models` — late-interaction models
- `--whisper-model <model>`, `--all-whisper-models` — Whisper transcription models
- `--captioning-model <id>`, `--captioning-precision <precision>`, `--captioning-backend <backend>` — Local captioning candidate
- `--classification-model <id>`, `--classification-precision <precision>`, `--classification-backend <backend>` — Local classification candidate
- `--tessdata-model <fast,best>`, `--tessdata-languages <list>` — Tesseract model sets and languages (default: all pinned languages)
- `--tessdata-only` — Download only Tesseract models; cannot be combined with flags that select other models

### serve

Start the API server (requires `api` feature).

```bash
xberg serve [FLAGS]
```

## Flags

- `-H, --host <host>` — Host to bind to (e.g., `127.0.0.1` or `0.0.0.0`). CLI arg overrides config file and environment variables.
- `-p, --port <port>` — Port to bind to. CLI arg overrides config file and environment variables.
- `--warm <families>` — Model families (`layout`, `embeddings`) to load before `GET /ready` answers 200. Overrides `XBERG_WARM`.
- `-c, --config <path>` — Path to config file (TOML, YAML, or JSON). Auto-discovers `xberg.{toml,yaml,yml,json}` in the current directory and its parents, up to the repository root or home directory, if omitted.
- `--no-config-discovery` — Skip config discovery and start from built-in defaults.

## Configuration Precedence

1. CLI arguments (`--host`, `--port`, `--warm`)
2. Environment variables (`XBERG_HOST`, `XBERG_PORT`, `XBERG_WARM`, and the extraction variables such as `XBERG_OCR_BACKEND`)
3. Config file (`[server]` section for server settings, read only from `--config`; a discovered file that sets
   something in it stops the command)
4. Built-in defaults (`127.0.0.1:8000`)

## Routes and authentication

| Route                                                        | Purpose                                       |
| ------------------------------------------------------------ | --------------------------------------------- |
| `GET /health`, `GET /ready`                                  | Probes; no token needed                       |
| `POST /v2/extract`                                           | Extract; multipart or JSON body               |
| `POST /v2/extract-async`, `GET`/`DELETE /v2/jobs/{job_id}`   | Run an extraction as a job, read or cancel it |
| `POST /v2/detect`                                            | Detect the MIME type                          |
| `GET /v2/formats`, `GET /v2/version`, `GET /v2/openapi.json` | Formats, version, OpenAPI schema              |
| `GET /admin/cache/stats`, `GET /admin/cache/manifest`        | Cache statistics and model manifest           |
| `DELETE /admin/cache/clear`, `POST /admin/cache/warm`        | Change the cache                              |
| `GET /admin/metrics`                                         | Metrics, in builds with `prometheus`          |

With `XBERG_API_TOKEN` set, requests send `Authorization: Bearer <token>` or `X-Api-Key: <token>`. Binding a
non-loopback host needs that token, or `XBERG_ALLOW_UNAUTHENTICATED=true` on a trusted network. The `/admin` routes
take `XBERG_ADMIN_TOKEN` instead and answer 403 when it is not set. An error response is
`{"code", "message", "request_id"}`.

Builds with `api-compat` also serve `PUT /process` and the Docling-compatible `/v1/convert/file` routes.

A request's `config` applies over the server's extraction config, and a per-input `config` over the request's.

## Examples

```bash
# Start server with defaults
xberg serve

# Start server on specific host and port; a host beyond loopback needs a token
export XBERG_API_TOKEN="$(openssl rand -hex 32)"
xberg serve --host 0.0.0.0 --port 3000

# Start server with config file
xberg serve --config xberg.toml

# Start server (environment variables override defaults)
XBERG_HOST=192.168.1.100 XBERG_PORT=8080 xberg serve
```

### mcp

Start the Model Context Protocol (MCP) server (requires `mcp` feature).

```bash
xberg mcp [FLAGS]
```

## Flags

- `-c, --config <path>` — Path to config file (TOML, YAML, or JSON). Auto-discovers `xberg.{toml,yaml,yml,json}` in the current directory and its parents, up to the repository root or home directory, if omitted.
- `--no-config-discovery` — Skip config discovery and start from built-in defaults.
- `--transport <stdio|http>` — Transport mode (default: `stdio`)
- `--host <host>` — HTTP host for http transport (default: `127.0.0.1`)
- `--port <port>` — HTTP port for http transport (default: `8001`)
- `--allowed-host <host>` — Extra `Host` header value the HTTP transport accepts (repeatable). Overrides
  `XBERG_MCP_ALLOWED_HOSTS` and `[mcp] allowed_hosts`.

The HTTP transport serves `/mcp`. It follows the same token rules as `serve`, and `cache_clear` and `cache_warm` need
`XBERG_ADMIN_TOKEN`. The `[mcp]` table is read only from a file passed with `--config`.

## Examples

```bash
# Start MCP server with stdio transport
xberg mcp

# Start MCP server with HTTP transport
xberg mcp --transport http

# Start MCP server on custom HTTP host/port; a host beyond loopback needs a token
export XBERG_API_TOKEN="$(openssl rand -hex 32)"
xberg mcp --transport http --host 0.0.0.0 --port 9000

# Start MCP server with config file
xberg mcp --config xberg.toml
```

## Configuration

### File Format

Configuration files support three formats with automatic detection:

- **TOML** — `.toml` extension (recommended)
- **YAML** — `.yaml` or `.yml` extension
- **JSON** — `.json` extension

### Configuration Precedence

Settings are applied in order from highest to lowest priority:

For `extract` and `batch`:

1. **Individual CLI flags** (e.g., `--ocr`, `--content-format markdown`)
2. **`XBERG_OCR_TESSDATA_MODEL`**
3. **Inline JSON config** (`--config-json` or `--config-json-base64`)
4. **Config file** (explicit `--config path.toml` or auto-discovered)
5. **Default values** (built-in library defaults)

`serve` and `mcp` apply the `XBERG_*` extraction variables over the config file at startup. `mcp` takes its HTTP address
from `--host` and `--port` only.

### Process Limits

`[concurrency]` (`max_threads`, `max_concurrent_ocr`) is a section of the config file and of `--config-json`, not of
`ExtractionConfig`. `--max-threads` and `--max-concurrent-ocr` override it. Without `max_threads` the thread budget is
the cgroup CPU quota, else at most 8; `XBERG_WORKER_PROCESSES=N` divides that automatic budget by `N`.

### Auto-Discovery

When no config file is specified, Xberg probes `xberg.toml`, `xberg.yaml`, `xberg.yml`, then `xberg.json` in the
current directory and each parent. The search stops after the first directory that contains `.git` or is the home
directory, and on Linux and macOS before any directory owned by another user. The per-user `xberg` config directory is
checked last.

### Example Configuration

```toml
# Top-level extraction options
use_cache = true
enable_quality_processing = true
output_format = "markdown"
ocr_mode = { mode = "auto" }

# OCR settings
[ocr]
backend = "tesseract"
language = "eng"

# Chunking settings
[chunking]
max_size = 2000
overlap = 200

# Language detection
[language_detection]
enabled = true

# Process-wide limits, fixed at the first extraction
[concurrency]
max_threads = 4
max_concurrent_ocr = 2

# Server configuration (for serve command)
[server]
host = "127.0.0.1"
port = 8000
```

## Exit Codes

| Code | Meaning                                                                                                     |
| ---- | ----------------------------------------------------------------------------------------------------------- |
| 0    | Success                                                                                                     |
| 1    | Extraction or other failure                                                                                 |
| 2    | Usage error: an unknown flag, a flag value the command does not accept, or flags that contradict each other |
| 3    | `batch` finished with some inputs failed and at least one result                                            |
| 4    | Missing runtime dependency or model                                                                         |
| 5    | Invalid configuration: config file, `--config-json`, server settings or environment variable                |

`batch` exits 1 without extracting anything when a local input does not exist. `doctor` exits 5 for a failed configuration,
server settings or `server.auth` check, else 4.

## Error Handling

The CLI validates input and provides clear error messages:

- **File not found** — Verify path exists and is readable
- **Invalid MIME type** — Ensure file is accessible and format is supported
- **Invalid JSON** — Check `--config-json` syntax
- **Invalid config file** — Verify TOML/YAML/JSON format
- **Invalid chunk parameters** — Ensure chunk-size > 0 and overlap < chunk-size

## Environment Variables

- `RUST_LOG` — Set logging level (e.g., `RUST_LOG=debug`)
- `XBERG_HOST` — Server bind host (used by `serve` command)
- `XBERG_API_TOKEN`, `XBERG_ADMIN_TOKEN` — Bearer tokens of the API and of the admin routes
- `XBERG_WARM` — Model families `serve` loads before it reports ready
- `XBERG_PORT` — Server bind port (used by `serve` command)
- `XBERG_OCR_TESSDATA_MODEL` — Tesseract model set, `fast` or `best` (also applies to `extract` and `batch`)
- `XBERG_LLM_API_KEY` — API key for LLM stages; `extract` and `batch` fill only unset keys, while `serve`, `mcp` and `doctor` replace the key of `structured_extraction.llm` and `ocr.vlm_config` only

## Common Patterns

### Extract with Custom Configuration

```bash
xberg extract document.pdf \
  --content-format markdown \
  --ocr \
  --quality
```

### Batch Process with Config File

```bash
xberg batch *.pdf --config extraction-config.toml
```

### CI/CD Integration

```bash
# Extract to JSON for downstream processing
xberg extract file.pdf --format json | jq '.result.content'

# Batch process with error handling
xberg batch docs/*.pdf --format json || exit 1
```

### Performance Tuning

```bash
# Disable cache for temporary processing
xberg extract file.pdf --no-cache

# Enable chunking for large documents
xberg extract large-file.pdf \
  --chunk \
  --chunk-size 5000 \
  --chunk-overlap 500
```

## Debugging

Enable detailed logging:

```bash
RUST_LOG=debug xberg extract document.pdf
```

Check cache statistics:

```bash
xberg cache stats --format json
```

Detect file MIME type:

```bash
xberg detect unknown-file --format json
```

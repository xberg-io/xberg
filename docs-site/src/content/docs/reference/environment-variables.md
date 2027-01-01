---
title: "Environment Variables Reference"
---

This document covers the XBERG\_\* environment variables.

## Configuration Precedence

Which sources apply, and in what order, depends on the entry point. In each table a later row wins over an earlier one.

### CLI `extract` and `batch`

| Order | Source                                                                                  |
| ----- | --------------------------------------------------------------------------------------- |
| 1     | Built-in defaults                                                                       |
| 2     | Config file (`--config`, otherwise the discovered `xberg.{toml,yaml,yml,json}`)         |
| 3     | Inline JSON (`--config-json`, or `--config-json-base64` when `--config-json` is absent) |
| 4     | `XBERG_OCR_TESSDATA_MODEL`                                                              |
| 5     | CLI flags                                                                               |

No other variable changes the extraction config here, with one exception: `XBERG_LLM_API_KEY` fills an `api_key` that
the sources above leave unset, and the content of the `--api-key-file` file takes its place when given.

### `serve` and `mcp` startup

| Order | Extraction config                                                                                                              | Server settings (`serve`)         | MCP HTTP address   |
| ----- | ------------------------------------------------------------------------------------------------------------------------------ | --------------------------------- | ------------------ |
| 1     | Built-in defaults                                                                                                              | Built-in defaults                 | Built-in defaults  |
| 2     | Config file (`--config`, otherwise discovered)                                                                                 | Config file given with `--config` |                    |
| 3     | `XBERG_*` variables listed under [Extraction Configuration](#extraction-configuration) and [LLM Integration](#llm-integration) | `XBERG_*` server variables        |                    |
| 4     |                                                                                                                                | `--host`, `--port`                | `--host`, `--port` |

`XBERG_HOST` and `XBERG_PORT` do not apply to `mcp`.

### REST and MCP requests

| Order | Source                                                 |
| ----- | ------------------------------------------------------ |
| 1     | The server's extraction config, as resolved at startup |
| 2     | The request's `config`                                 |
| 3     | The per-input `config`                                 |

Request and per-input JSON is merged recursively into the config below it, as a
[JSON Merge Patch](https://www.rfc-editor.org/rfc/rfc7386); see
[Loading Precedence](/guides/configuration/#loading-precedence). In a request, `null` removes a key and restores its
default; in a per-input `config`, a `null` section inherits the one below. A request cannot raise the limits or change
the settings the server reserves for its operator.

## When to Use Environment Variables

Environment variables are ideal for:

- **Container/Cloud Deployments**: Docker, serverless, and orchestrated environments where config files are impractical
- **CI/CD Pipelines**: Override settings per environment (dev, staging, production)
- **Simple Overrides**: Changing one or two settings without managing a config file
- **Secrets Management**: Using secret management systems that inject values as env vars

For complex configurations with many settings, configuration files are recommended:

```toml title="Example Configuration File"
# xberg.toml is cleaner for multiple settings
[ocr]
language = "eng"
backend = "tesseract"

[chunking]
max_size = 2000
overlap = 300
```

## API Server Configuration

These variables control the Xberg server's network behavior and request handling.

Every boolean variable is on for `1`, `true`, `yes` or `on`, in any case, and off for any other value. A variable
that is set replaces the value of the config file. The Rust server functions that take a `ServerConfig` read no
variable: call `ServerConfig::apply_env_overrides` first.

### XBERG_HOST

**Type**: `String`
**Default**: `127.0.0.1`
**Valid Values**: Any IPv4 or IPv6 address, or hostname

The server bind address. Use `0.0.0.0` to listen on all interfaces. A host name is resolved at start, and the server
binds the first of its addresses that it can. Every one of them must be allowed to bind, so a name with a
non-loopback address needs `XBERG_API_TOKEN` or `XBERG_ALLOW_UNAUTHENTICATED`.

```bash title="Server Bind Address Examples"
# Listen only on localhost (default)
export XBERG_HOST=127.0.0.1

# Listen on all interfaces (Docker, cloud deployments)
export XBERG_HOST=0.0.0.0

# Listen on specific interface
export XBERG_HOST=192.168.1.100
```

### XBERG_PORT

**Type**: `u16` (1-65535)
**Default**: `8000`

The server port number.

```bash title="Server Port Examples"
export XBERG_PORT=3000
export XBERG_PORT=8080
```

**Error**: Port must be a valid u16 number:

```text
XBERG_PORT must be a valid u16 number, got 'invalid': invalid digit found in string
```

### XBERG_API_TOKEN

**Type**: `String`
**Default**: Unset (no authentication)

Bearer token for the REST API. When set, every route except `GET /health`, `GET /ready` and the `/admin` routes (see `XBERG_ADMIN_TOKEN`) requires either `Authorization: Bearer <token>` or `X-Api-Key: <token>`; the comparison is constant-time. Repeated or conflicting credential headers are rejected. A blank value counts as unset. The token must be printable ASCII so it can be sent in either header. The MCP HTTP transport (`xberg mcp --transport http`) uses the same token and the same startup check. When unset, the server refuses to bind a non-loopback host unless `XBERG_ALLOW_UNAUTHENTICATED` is set.

```bash title="API token"
export XBERG_API_TOKEN="$(openssl rand -hex 32)"
```

### XBERG_ADMIN_TOKEN

**Type**: `String`
**Default**: Unset (admin routes refused)

Bearer token for the operator routes: `/admin/cache/*` and `/admin/metrics`, and the `cache_clear` and `cache_warm` tools of the MCP HTTP transport. It is sent like the API token, and the API token does not open these routes. A request without a credential gets `401` and one with another credential `403`. While the variable is unset every `/admin` request gets `403`, on loopback too. A blank value counts as unset, and the token must be printable ASCII. The server warns at start when it equals `XBERG_API_TOKEN`. It does not allow a non-loopback bind on its own.

```bash title="Admin token"
export XBERG_ADMIN_TOKEN="$(openssl rand -hex 32)"
```

### XBERG_ALLOW_UNAUTHENTICATED

**Type**: `bool` (`1`, `true`, `yes`, `on`)
**Default**: `false`

Allows the server to start on a non-loopback host (such as `0.0.0.0`) without `XBERG_API_TOKEN`. It assumes the network in front of the server is trusted: use it only when access is already restricted, for example by a reverse proxy or a private network.

### XBERG_WARM

**Type**: `String` (comma-separated list of `layout`, `embeddings`)
**Default**: Empty (no warm-up)

Model families to load before `GET /ready` answers 200. `serve --warm` overrides it, and an empty value disables
warming. In a config file the setting is `[server] warm`, a list. If a family fails to load, the server stops and
`serve` exits with an error.

### XBERG_MCP_ALLOWED_HOSTS

**Type**: `String` (comma-separated list)
**Default**: Empty (loopback hosts only)

`Host` header values the MCP HTTP transport accepts on top of the loopback ones. `--allowed-host` overrides it, and it
overrides `[mcp] allowed_hosts`.

### XBERG_CORS_ORIGINS

**Type**: `String` (comma-separated list)
**Default**: Empty (denies cross-origin requests)

Whitelist of allowed CORS origins. When empty, cross-origin browser requests are denied. The entry `*` allows every origin.

```bash title="CORS Origins Configuration"
# Deny cross-origin requests (default)
# unset XBERG_CORS_ORIGINS

# Allow every origin
export XBERG_CORS_ORIGINS="*"

# Allow specific origins
export XBERG_CORS_ORIGINS="https://api.example.com, https://app.example.com"

# Single origin
export XBERG_CORS_ORIGINS="https://trusted.com"
```

**Security Warning**: Be explicit with CORS origins in production. Allowing all origins (`*`) means any website can call your API on behalf of users. In Xberg, `*` must be set explicitly - be intentional about this choice.

```bash title="CORS Security Best Practices"
# Production: Restrict to known origins
export XBERG_CORS_ORIGINS="https://app.mycompany.com, https://admin.mycompany.com"

# Development: Can use wildcard, but understand the security implications
# Don't use wildcard in production unless absolutely necessary
```

### XBERG_MAX_REQUEST_BODY_BYTES

**Type**: `usize` (bytes)
**Default**: `104857600` (100 MB)

Maximum size of HTTP request bodies, on the REST API and on `/mcp` of the MCP HTTP transport. Prevents oversized
requests from consuming server resources.

```bash title="Max Request Body Size Examples"
# 50 MB
export XBERG_MAX_REQUEST_BODY_BYTES=52428800

# 200 MB
export XBERG_MAX_REQUEST_BODY_BYTES=209715200

# 500 MB
export XBERG_MAX_REQUEST_BODY_BYTES=524288000
```

**Note**: Both `XBERG_MAX_REQUEST_BODY_BYTES` and `XBERG_MAX_MULTIPART_FIELD_BYTES` control upload limits. Adjust both for consistent behavior.

### XBERG_MAX_MULTIPART_FIELD_BYTES

**Type**: `usize` (bytes)
**Default**: `104857600` (100 MB)

Maximum size of one multipart form field, such as an uploaded file or the `config` field. The server answers a larger
field with `413` and names the field. The request body limit applies too, so a value above
`XBERG_MAX_REQUEST_BODY_BYTES` has no effect.

```bash title="Max Multipart Field Size Examples"
# 100 MB (default)
export XBERG_MAX_MULTIPART_FIELD_BYTES=104857600

# 500 MB for large document processing
export XBERG_MAX_REQUEST_BODY_BYTES=524288000
export XBERG_MAX_MULTIPART_FIELD_BYTES=524288000

# 1 GB for extreme cases
export XBERG_MAX_REQUEST_BODY_BYTES=1073741824
export XBERG_MAX_MULTIPART_FIELD_BYTES=1073741824
```

### XBERG_API_ALLOW_LOCAL_URI_INPUTS

**Type**: `Boolean` (`1`, `true`, `yes`, or `on` to enable; case-insensitive)
**Default**: Disabled (unset)

Allow the API server to accept local file paths and `file://` URIs as extraction inputs. When unset, the server rejects local file and `file://` inputs and only accepts remote (`http`/`https`) URIs.

```bash title="Allow Local File Inputs"
# Permit local file and file:// URI inputs (server only)
export XBERG_API_ALLOW_LOCAL_URI_INPUTS=1
```

**Security Warning**: Enabling this lets API clients read files from the server's local filesystem. Leave disabled unless the server is trusted and isolated.

### XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS

**Type**: `Boolean` (`1`, `true`, `yes`, or `on` to enable; case-insensitive)
**Default**: Disabled (unset)

Allow a REST API or MCP-over-HTTP request config to add or change an LLM stage (for example `structured_extraction.llm` or `ocr.vlm_config`) that authenticates with the server's environment credentials: provider API-key variables such as `OPENAI_API_KEY`, the AWS credential chain, or Vertex AI application default credentials. When unset, such a request is rejected with a validation error. Without it, a request may only send an LLM stage that the server config defines at the same place, unchanged in every setting, and may not change the settings that decide whether that stage runs (such as `ocr.backend`, `ocr.vlm_fallback`, `ocr.pipeline`, whether `ocr_mode` disables OCR, `ner.backend`, `summarization.strategy`, `chunking`, `images.extract_images` or `postprocessor`); any added, changed or newly enabled stage is rejected. MCP over stdio runs as the operator and is not affected, nor are the library and CLI.

```bash title="Allow Caller LLM Stages"
# Let REST and MCP HTTP callers run LLM stages billed to the server's credentials
export XBERG_ALLOW_CALLER_LLM_ENV_CREDENTIALS=1
```

**Security Warning**: Enabling this lets any client that can reach the server spend the server's LLM provider quota.

### XBERG_MCP_ALLOW_LOCAL_URI_INPUTS

**Type**: `Boolean` (`1`, `true`, `yes`, or `on` to enable; case-insensitive)
**Default**: Disabled (unset)

Allow the MCP server's HTTP transport to accept local file paths and `file://` URIs as extraction inputs and to run `detect_mime_type`. When unset, the HTTP transport rejects them and only accepts bytes and remote (`http`/`https`) URIs. The stdio transport always accepts local paths. On both transports a local path must resolve inside a root (see `XBERG_MCP_ROOTS`).

```bash title="Allow Local File Inputs over MCP HTTP"
export XBERG_MCP_ALLOW_LOCAL_URI_INPUTS=1
```

**Security Warning**: Enabling this lets MCP HTTP clients read files from the server's local filesystem. Leave disabled unless every client that can reach the server is trusted.

### XBERG_MCP_ROOTS

**Type**: list of directories, separated like `PATH` (`:` on Unix, `;` on Windows)
**Default**: `[mcp] roots` of the config file passed with `--config`, else the working directory, unless it is the
filesystem root

Directories that local paths and `file://` URIs sent to MCP tools must resolve inside. A stdio client that declares its own roots replaces this list. Entries that do not exist are skipped.

```bash title="Set the MCP Roots"
export XBERG_MCP_ROOTS="/srv/documents:/srv/inbox"
```

### XBERG_JOB_TIMEOUT_SECS

**Type**: `u64` (seconds)
**Default**: `600`

Longest time an asynchronous API job may run. A shorter `extraction_timeout_secs` in the effective config applies
instead; a longer one, or `0` (no limit), is replaced by this value. Must be greater than zero.

```bash title="Async job time limit"
export XBERG_JOB_TIMEOUT_SECS=1800
```

### XBERG_MAX_CONCURRENT_REQUESTS

**Type**: `usize`
**Default**: twice the CPU count, at least `4` and at most `32`

Extraction and cache requests the API server runs at once; a further one waits for a slot. `/v2/detect` has a second pool
of the same size, and so do running async jobs. The MCP HTTP transport applies the same number to requests on `/mcp`
and, counted apart, to running tool calls. `0` removes the limit.

```bash title="Fewer concurrent requests"
export XBERG_MAX_CONCURRENT_REQUESTS=4
```

### XBERG_REQUEST_TIMEOUT_SECS

**Type**: `u64` (seconds)
**Default**: `300`

Deadline for one extraction request to the API server, including reading its body and waiting for an admission slot and
a document slot. A request still queued for admission at the deadline gets `503`; an admitted one is cancelled and gets
`504`. `/v2/detect` takes the deadline too and has admission slots of its own, a pool of `XBERG_MAX_CONCURRENT_REQUESTS`
slots apart from the extraction slots; the cache routes take no deadline. Async jobs are bounded by
`XBERG_JOB_TIMEOUT_SECS` instead. `0` removes the deadline.

On the MCP HTTP transport the deadline covers each request to `/mcp` until its response starts. For a call of
`extract`, `extract_batch` or `cache_warm` it covers only receiving the body; each `extract` or `extract_batch` call,
including its wait for a slot, then has a deadline of its own.

```bash title="Longer request deadline"
export XBERG_REQUEST_TIMEOUT_SECS=900
```

### XBERG_MAX_INPUTS_PER_REQUEST

**Type**: `usize`
**Default**: `64`

Most inputs one `/v2/extract` or `/v2/extract-async` request, or one MCP `extract_batch` call, may carry. More gets `400`
over HTTP and an invalid-params error over MCP. `0` removes the limit.

```bash title="Larger batches"
export XBERG_MAX_INPUTS_PER_REQUEST=256
```

### XBERG_MAX_QUEUED_JOB_BYTES

**Type**: `usize` (bytes)
**Default**: `1073741824`

Input bytes that pending and running async jobs may hold together. A job over the limit gets `429`. An empty queue
accepts a job of any size. `0` removes the limit.

```bash title="Smaller job queue"
export XBERG_MAX_QUEUED_JOB_BYTES=268435456
```

## Extraction Configuration

These variables control document extraction behavior, including OCR, text chunking, and caching.

A variable sets a value in the loaded configuration and never creates a section. A variable whose section is absent is
ignored with a warning that names both; an invalid value is still an error. The resulting configuration is validated as a
whole.

| Variables                                                                                                           | Section the configuration must have         |
| ------------------------------------------------------------------------------------------------------------------- | ------------------------------------------- |
| `XBERG_OCR_LANGUAGE`, `XBERG_OCR_BACKEND`, `XBERG_OCR_MODEL_VERSION`, `XBERG_OCR_MODEL_TIER`, `XBERG_VLM_OCR_MODEL` | `ocr`                                       |
| `XBERG_CHUNKING_MAX_SIZE`, `XBERG_CHUNKING_OVERLAP`, `XBERG_CHUNKING_TOKENIZER`                                     | `chunking`                                  |
| `XBERG_VLM_EMBEDDING_MODEL`, `XBERG_EMBEDDING_PLUGIN_NAME`                                                          | `chunking.embedding`                        |
| `XBERG_TOKEN_REDUCTION_MODE`                                                                                        | `token_reduction`                           |
| `XBERG_LLM_MODEL`                                                                                                   | `structured_extraction`                     |
| `XBERG_LLM_API_KEY`, `XBERG_LLM_BASE_URL`                                                                           | `structured_extraction` or `ocr.vlm_config` |
| `XBERG_CSV_DELIMITER`, `XBERG_CSV_COMMENT_PREFIXES`                                                                 | `csv`                                       |

`XBERG_OCR_TESSDATA_MODEL`, `XBERG_CACHE_ENABLED`, `XBERG_OUTPUT_FORMAT`, `XBERG_DISABLE_OCR` and `XBERG_STRICT_PARSE`
always apply.

Without an `ocr` section, images embedded in documents are not OCR'd and a PDF goes to the OCR fallback only when it has
no native text at all. A deployment that set only `XBERG_OCR_LANGUAGE` or `XBERG_OCR_BACKEND` to get that OCR must add
`[ocr]` to its config file.

### XBERG_OCR_LANGUAGE

**Type**: `String` (one language)
**Default**: `eng` (English)

OCR language for scanned documents: a Tesseract model name, an ISO 639 code or an English name. The selected backend
must be able to read it.

```bash title="OCR Language Configuration"
# English (default)
export XBERG_OCR_LANGUAGE=eng

# German
export XBERG_OCR_LANGUAGE=deu

# French
export XBERG_OCR_LANGUAGE=fra

# Spanish
export XBERG_OCR_LANGUAGE=spa

# Chinese (Simplified)
export XBERG_OCR_LANGUAGE=chi_sim

# Japanese
export XBERG_OCR_LANGUAGE=jpn
```

**Supported Codes**: All backends share one vocabulary, so `deu`, `de` and `german` name the same language. A language
the selected backend cannot read is a validation error. See [OCR Language Support](/reference/ocr-languages/).

### XBERG_OCR_BACKEND

**Type**: `String`
**Default**: `tesseract`
**Valid Values**: `tesseract`, `paddleocr`, `paddle-ocr`, `sceptre`, `vlm`

OCR engine to use for text extraction from images and scanned documents.

```bash title="OCR Backend Selection"
# Tesseract (open source, good for English)
export XBERG_OCR_BACKEND=tesseract

# PaddleOCR (fast, good accuracy across languages)
export XBERG_OCR_BACKEND=paddleocr

# Sceptre (CPU inference)
export XBERG_OCR_BACKEND=sceptre
```

**Performance Notes**:

- **tesseract**: Fastest, best for English and Latin scripts
- **paddleocr**: Fast with good accuracy for many languages
- **sceptre**: EasyOCR Gen2 CRAFT + CRNN inference through ONNX Runtime on desktop/server and tract on Android/iOS. WebAssembly requires the opt-in Sceptre worker build/API and caller-supplied model bytes.

### XBERG_OCR_MODEL_VERSION

**Type**: `String`
**Default**: `pp-ocrv6`
**Valid Values**: `pp-ocrv6`, `pp-ocrv5`

PaddleOCR model generation, `ocr.paddle_ocr_settings.model_version`.

```bash title="PaddleOCR model generation"
export XBERG_OCR_MODEL_VERSION=pp-ocrv5
```

### XBERG_OCR_MODEL_TIER

**Type**: `String`
**Default**: `mobile`
**Valid Values**: `medium`, `small`, `tiny` for `pp-ocrv6`; `mobile`, `server` for `pp-ocrv5`

PaddleOCR model tier, `ocr.paddle_ocr_settings.model_tier`. With `pp-ocrv6`, `mobile` resolves to `small` and `server`
to `medium`.

```bash title="PaddleOCR model tier"
export XBERG_OCR_MODEL_TIER=medium
```

### XBERG_OCR_TESSDATA_MODEL

**Type**: `String`
**Default**: `fast`
**Valid Values**: `fast`, `best`

Tesseract model set. It sets the top-level `tessdata_model`, so it needs no `ocr` section, and it replaces an `ocr`
section's own `tessdata_model`. This is the one extraction variable `extract` and `batch` apply.

```bash title="Tesseract model set"
export XBERG_OCR_TESSDATA_MODEL=best
```

### XBERG_DISABLE_OCR

**Type**: `Boolean` (`true`/`1` or `false`/`0`, case-insensitive)
**Default**: `false`

Disable OCR entirely. When enabled, scanned or image-only documents are not passed through any OCR backend.

```bash title="Disable OCR"
# Turn off OCR for all extractions
export XBERG_DISABLE_OCR=true

# Re-enable OCR (default)
export XBERG_DISABLE_OCR=false
```

### XBERG_STRICT_PARSE

**Type**: `Boolean` (`true`/`1` or `false`/`0`, case-insensitive)
**Default**: `false`

Return an error when a YAML, JSON, TOML or XML document cannot be parsed, or when the XML entity-length or table-cell
limit trips on a text-like input. When `false`, such input is extracted as plain text and the reason is recorded in
`processing_warnings`.

```bash title="Keep parse errors"
export XBERG_STRICT_PARSE=true
```

### XBERG_CHUNKING_MAX_SIZE

**Type**: `usize` (positive integer)
**Default**: `1000` (characters)

Maximum number of characters per text chunk. Smaller chunks are useful for LLM context windows.

```bash title="Chunk Size Configuration"
# Small chunks for token-constrained LLMs
export XBERG_CHUNKING_MAX_SIZE=512

# Default: balanced for most use cases
export XBERG_CHUNKING_MAX_SIZE=1000

# Larger chunks for fewer splits
export XBERG_CHUNKING_MAX_SIZE=2000

# Very large chunks for comprehensive context
export XBERG_CHUNKING_MAX_SIZE=4000
```

**Validation**: Must be greater than 0. Must be greater than `XBERG_CHUNKING_OVERLAP`.

### XBERG_CHUNKING_OVERLAP

**Type**: `usize` (non-negative integer)
**Default**: `200` (characters)

Character overlap between consecutive chunks. Maintains context across chunk boundaries.

```bash title="Chunk Overlap Configuration"
# No overlap (creates discontinuities)
export XBERG_CHUNKING_OVERLAP=0

# Default: 20% overlap with 1000-char chunks
export XBERG_CHUNKING_OVERLAP=200

# More overlap: 30% for better context continuity
export XBERG_CHUNKING_OVERLAP=300

# High overlap for sensitive documents
export XBERG_CHUNKING_OVERLAP=500
```

**Validation**: Must be less than `XBERG_CHUNKING_MAX_SIZE`.

**Example Error**:

```text
overlap (500) must be less than max_size (1000)
```

### XBERG_CHUNKING_TOKENIZER

**Type**: `String` (tokenizer model identifier)
**Default**: unset (character-based chunk sizing)

Switch chunk sizing from characters to tokens using the named tokenizer model. When set, chunk boundaries are measured in tokens rather than characters.

```bash title="Token-Based Chunk Sizing"
# Size chunks by a tokenizer model
export XBERG_CHUNKING_TOKENIZER=bert-base-uncased
```

**Note**: Requires the `chunking-tokenizers` build feature. Must not be empty.

### XBERG_CSV_DELIMITER

**Type**: `String` (one ASCII character)
**Default**: unset (auto-detected)

CSV field delimiter, `csv.delimiter`. TSV input always uses the tab character.

```bash title="CSV delimiter"
export XBERG_CSV_DELIMITER=';'
```

### XBERG_CSV_COMMENT_PREFIXES

**Type**: `String` (comma-separated list)
**Default**: unset (no line is treated as a comment)

Line prefixes that mark a CSV or TSV comment line to skip, `csv.comment_prefixes`. Surrounding whitespace and empty
entries are dropped, and at least one prefix must remain.

```bash title="CSV comment prefixes"
export XBERG_CSV_COMMENT_PREFIXES='#,//'
```

### XBERG_CACHE_ENABLED

**Type**: `Boolean` (`true` or `false`, case-insensitive)
**Default**: `false`

Enable or disable extraction result caching. Cache stores results to avoid reprocessing identical documents. The CLI
`extract` and `batch` commands turn caching on without this variable and do not read it; use `--no-cache` or
`use_cache = false` in the config file to turn it off there.

```bash title="Cache Enable/Disable"
# Enable cache
export XBERG_CACHE_ENABLED=true

# Disable cache (development, testing, or when cache is problematic)
export XBERG_CACHE_ENABLED=false

# Case insensitive
export XBERG_CACHE_ENABLED=TRUE
export XBERG_CACHE_ENABLED=False
```

### XBERG_OUTPUT_FORMAT

**Type**: `String`
**Default**: `markdown`
**Valid Values**: `plain` (alias `text`), `markdown` (alias `md`), `djot`, `html`, `json`, `doctags`, or the name of a
registered renderer. Names are case-sensitive; a built-in name in another case is rejected.

Controls the text content format of extraction results. Determines how extracted text is formatted in the result output.

```bash title="Output Format Options"
# Plain text content only
export XBERG_OUTPUT_FORMAT=plain

# Markdown formatted output (default)
export XBERG_OUTPUT_FORMAT=markdown

# Djot markup format
export XBERG_OUTPUT_FORMAT=djot

# HTML formatted output
export XBERG_OUTPUT_FORMAT=html
```

**Use Cases**:

| Format     | Use Case                                                        |
| ---------- | --------------------------------------------------------------- |
| `plain`    | Raw extracted text without formatting                           |
| `markdown` | Structured text with headings, lists, emphasis (RAG, LLM input) |
| `djot`     | Lightweight markup, alternative to Markdown                     |
| `html`     | Rich formatted output for web display                           |

**Example:**

```bash title="Extract with markdown formatting"
export XBERG_OUTPUT_FORMAT=markdown
xberg
```

### XBERG_TOKEN_REDUCTION_MODE

**Type**: `String`
**Default**: `off`
**Valid Values**: `off`, `light`, `moderate`, `aggressive`, `maximum`

Token reduction aggressiveness for compressing extracted text while preserving meaning. Useful when working with token-limited LLMs.

```bash title="Token Reduction Mode Options"
# No reduction (keep all text as-is)
export XBERG_TOKEN_REDUCTION_MODE=off

# Light reduction: Remove common stopwords, minimal impact
export XBERG_TOKEN_REDUCTION_MODE=light

# Moderate reduction: Balance between compression and meaning preservation
export XBERG_TOKEN_REDUCTION_MODE=moderate

# Aggressive reduction: Significant compression, some detail loss
export XBERG_TOKEN_REDUCTION_MODE=aggressive

# Maximum reduction: Extreme compression for token-constrained scenarios
export XBERG_TOKEN_REDUCTION_MODE=maximum
```

**Impact on Tokens**:

| Mode         | Typical Reduction | Use Case                                    |
| ------------ | ----------------- | ------------------------------------------- |
| `off`        | 0%                | Full preservation, no compression           |
| `light`      | 10-15%            | Minimal impact, clean up obvious redundancy |
| `moderate`   | 25-35%            | Balanced approach for most scenarios        |
| `aggressive` | 40-50%            | Significant compression, still readable     |
| `maximum`    | 50-70%            | Extreme compression, lose some detail       |

## Runtime Configuration

Control cache location, debug output, and runtime behavior.

### XBERG_CACHE_DIR

**Type**: `String` (file system path)
**Default**: Platform-specific global cache directory

Override the default cache directory for storing extraction cache, models, and intermediate files. When unset, Xberg uses a platform-appropriate global cache:

- **Linux**: `~/.cache/xberg/` (or `$XDG_CACHE_HOME/xberg/`)
- **macOS**: `~/Library/Caches/xberg/`
- **Windows**: `%LOCALAPPDATA%/xberg/`

If the platform cache directory cannot be determined, Xberg falls back to `~/.cache/xberg/`, then `.xberg/` in the current working directory as a last resort.

```bash title="Cache Directory Configuration"
# Default: uses platform-specific global cache (recommended)
# unset XBERG_CACHE_DIR

# Store cache in specific location
export XBERG_CACHE_DIR=/var/cache/xberg

# Docker: Use volume mount
export XBERG_CACHE_DIR=/data/xberg-cache

# Development: Quick local cleanup
export XBERG_CACHE_DIR=/tmp/xberg-cache
```

**Directory Structure**: Xberg creates subdirectories for different cache types:

```text
$XBERG_CACHE_DIR/
  ocr/                    # OCR result cache
  embeddings/             # Chunk embedding cache
  extractions/            # Full extraction cache
  ort-optimized/          # Saved ONNX Runtime graphs for CPU layout models
```

### XBERG_MODEL_PATH

**Type**: `String` (platform path list: `:` on Unix, `;` on Windows)
**Default**: Unset

Ordered, read-only Hugging Face cache roots (the `models--<owner>--<name>/snapshots/<revision>/` layout) searched before the writable cache. Point every replica at one root-owned directory baked into the image or mounted read-only, so the nodes share one page-cache copy of the models instead of copying them into each pod. Pinned SHA-256 digests are still checked; a corrupt store file is never rewritten or moved, so offline it is an error and online a fresh copy goes to the writable cache. Unreadable roots are skipped with a warning. Unset, model resolution is unchanged.

`xberg cache seal-model-store <root>`, run as root, writes `<root>/.xberg-store-manifest` with each file's device, inode, size, timestamps and SHA-256. A process that is not root then skips hashing a file whose identity still matches, but only while the file, its directories and the manifest are root-owned and not group- or world-writable. Seal on the filesystem the store is served from; a different mount hashes as before. A manifest written while a container image is built records identities that do not survive the image being unpacked, so it matches nothing there.

Each root is also searched for Tesseract language packs at `<root>/tessdata/<model>` (`fast` or `best`) before the writable cache. The full container image sets `XBERG_MODEL_PATH=/usr/share/xberg/models` and ships its PaddleOCR and layout models and warmed Tesseract `tessdata_fast` data in that store, unsealed.

```bash title="Share a Read-Only Model Store"
export XBERG_MODEL_PATH=/usr/share/xberg/models
```

### XBERG_OFFLINE

**Type**: `Boolean` (`1`, `true`, `yes` or `on`, case-insensitive)
**Default**: Disabled

Stop model downloads: Hugging Face models, Tesseract language data and the formula-recognition weights. Files that are already cached and verified are used as before; a missing one is an error that names offline mode. `HF_HUB_OFFLINE` and `HUGGINGFACE_HUB_OFFLINE` have the same effect.

```bash title="Disable Model Downloads"
export XBERG_OFFLINE=1
```

### XBERG_ORT_OPTIMIZED_CACHE

**Type**: `Boolean` (`0`, `false`, `off` or `no` disables, case-insensitive)
**Default**: Enabled

Reuse ONNX Runtime's optimised graph for CPU-only layout and inference sessions across processes, so a cold start skips graph optimisation. The graph is saved under `$XBERG_CACHE_DIR/ort-optimized/` only for a model verified against its pinned SHA-256 in the same process, and its own SHA-256 is checked before every load. The directory must be owned by the current user and not writable by group or others; otherwise the cache is skipped with a warning. GPU and CoreML sessions never use it.

```bash title="Disable the Saved-Graph Cache"
export XBERG_ORT_OPTIMIZED_CACHE=0
```

### XBERG_CI_DEBUG

**Type**: `Boolean` (presence check: set to any value to enable)
**Default**: Disabled (unset)

Enable detailed debug logging for CI environments. Outputs step-by-step timing and parameter information for OCR operations.

```bash title="Enable CI Debug Logging"
# Enable CI debug output
export XBERG_CI_DEBUG=1
export XBERG_CI_DEBUG=true
export XBERG_CI_DEBUG=yes

# Output example:
# [xberg::ocr] perform_ocr:start bytes=1024000 language=eng output=text use_cache=true
# [xberg::ocr] perform_ocr:end duration_ms=2534
```

**Use Cases**:

- Debugging slow OCR operations
- Tracing cache hits/misses
- Performance profiling in CI pipelines
- Understanding extraction pipeline behavior

### XBERG_DEBUG_OCR (removed — use `RUST_LOG`)

**Superseded**: OCR debug output now routes through `tracing` instead of a dedicated environment
variable. Setting `XBERG_DEBUG_OCR` no longer does anything; select the log level instead.

The per-page OCR gate decision (fallback, character counts, coverage ratios) is emitted at `debug`
level under the `xberg::pdf::ocr` target.

```bash title="Enable OCR Debug Logging"
# Enable via the tracing filter (the CLI also accepts --log-level debug)
export RUST_LOG="xberg::pdf::ocr=debug"

# Output example (emitted at debug level):
# per-page OCR gate decision fallback=true non_whitespace=8543 alnum=7234 meaningful_words=312 ...
```

**Diagnostic Information**:

- Whether OCR fallback was triggered
- Character counts (whitespace, alphanumeric)
- Word counts and coverage ratios
- Coverage thresholds and decisions

## Memory & Performance

Configure caching for string encoding operations to optimize performance.

### XBERG_ENCODING_CACHE_MAX_ENTRIES

**Type**: `usize` (positive integer)
**Default**: `10000`

Maximum number of strings cached in the encoding cache. Each entry consumes memory proportional to string length.

```bash title="Encoding Cache Entry Limit"
# Default: reasonable for most applications
export XBERG_ENCODING_CACHE_MAX_ENTRIES=10000

# Higher for very large batches
export XBERG_ENCODING_CACHE_MAX_ENTRIES=50000

# Lower to reduce memory usage
export XBERG_ENCODING_CACHE_MAX_ENTRIES=1000
```

### XBERG_ENCODING_CACHE_MAX_BYTES

**Type**: `usize` (bytes)
**Default**: `104857600` (100 MB)

Maximum total size of cached strings in bytes. Once exceeded, least-used entries are evicted.

```bash title="Encoding Cache Size Limit"
# Default: 100 MB
export XBERG_ENCODING_CACHE_MAX_BYTES=104857600

# Larger cache for high-throughput scenarios
export XBERG_ENCODING_CACHE_MAX_BYTES=524288000  # 500 MB

# Smaller cache for memory-constrained environments
export XBERG_ENCODING_CACHE_MAX_BYTES=10485760   # 10 MB
```

### XBERG_PDF_FONT_CACHE_ENTRIES

**Type**: `usize` (non-negative integer)
**Default**: `1024`

Maximum number of parsed fonts the process-wide PDF font cache keeps across documents. The cache is also capped at 128 MB of embedded font programs. `0` disables it. An unparseable value is ignored with a warning. Read once, when the first PDF is opened.

```bash title="PDF Font Cache Entry Limit"
export XBERG_PDF_FONT_CACHE_ENTRIES=4096
```

## LLM Integration

Configure LLM-powered features such as structured extraction, vision-based OCR, and provider-hosted embeddings.

### XBERG_LLM_MODEL

**Type**: `String`
**Default**: None (must be set explicitly or via config)

Default LLM model for structured extraction. Uses [liter-llm](https://github.com/xberg-io/liter-llm) model format (`provider/model-name`).

```bash title="LLM Model Configuration"
# OpenAI
export XBERG_LLM_MODEL=openai/gpt-4o-mini

# Anthropic
export XBERG_LLM_MODEL=anthropic/claude-sonnet-4-20250514

# Local provider
export XBERG_LLM_MODEL=ollama/llama3
```

### XBERG_LLM_API_KEY

**Type**: `String`
**Default**: unset

Xberg-wide API key for LLM-backed features. Which stages receive it, and whether it replaces a configured key, depends
on the entry point:

- `extract` and `batch`: an `api_key` set in the config file or inline JSON wins. An unset one takes the content of the
  `--api-key-file` file, then `XBERG_LLM_API_KEY`. This reaches `ocr.vlm_config`, the `vlm_config` of each
  `ocr.pipeline` stage, `structured_extraction.llm`, the `chunking.embedding` LLM model, `ner.llm`,
  `redaction.ner.llm`, `summarization.llm`, `translation.llm`, `page_classification.llm`, `chunk_classification.llm`,
  `captioning.llm` and `image_classification.llm`. The per-file sections of `batch --file-configs` take the same key.
- `embed --provider llm`: the variable is used when `--api-key-file` is absent.
- `serve`, `mcp` and `doctor`: the variable replaces the `api_key` of `structured_extraction.llm` and `ocr.vlm_config`,
  including one from the config file. It reaches no other LLM stage.

Any LLM stage not listed for an entry point needs `api_key` in its config or the provider's own variable.

An LLM config still without a key falls back to the provider's own variable (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`,
`GOOGLE_API_KEY`, …), resolved inside liter-llm.

**Local providers** (Ollama, LM Studio, vLLM, llama.cpp, LocalAI, llamafile) skip every API-key lookup.

```bash title="LLM API Key Configuration"
# Set the Xberg-wide key (the stages it reaches depend on the command)
export XBERG_LLM_API_KEY=sk-...

# Or use provider-standard env vars (higher precedence within liter-llm fallback chain)
export OPENAI_API_KEY=sk-...
export ANTHROPIC_API_KEY=sk-ant-...
```

**Security Warning**: Prefer using provider-standard environment variables (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, etc.) or a secrets manager over `XBERG_LLM_API_KEY`. This variable is provided for cases where explicit key routing is needed and provider-standard vars are not suitable.

### XBERG_LLM_BASE_URL

**Type**: `String`
**Default**: None (uses provider default)

Custom base URL for the structured extraction LLM provider. Useful for self-hosted models, proxies, or alternative API-compatible endpoints.

```bash title="LLM Base URL Configuration"
# Custom OpenAI-compatible endpoint
export XBERG_LLM_BASE_URL=https://api.example.com

# Local Ollama instance
export XBERG_LLM_BASE_URL=http://localhost:11434
```

### XBERG_VLM_OCR_MODEL

**Type**: `String`
**Default**: None (must be set explicitly or via config)

VLM (Vision Language Model) model for vision-based OCR. When configured, Xberg can use a vision model as an OCR backend, sending document images directly to the VLM for text extraction.

```bash title="VLM OCR Model Configuration"
# OpenAI GPT-4o for vision OCR
export XBERG_VLM_OCR_MODEL=openai/gpt-4o

# Anthropic Claude for vision OCR
export XBERG_VLM_OCR_MODEL=anthropic/claude-sonnet-4-20250514
```

### XBERG_VLM_EMBEDDING_MODEL

**Type**: `String`
**Default**: None (must be set explicitly or via config)

LLM model for provider-hosted embeddings. Instead of running local ONNX embedding models, Xberg can delegate embedding generation to a cloud provider's embedding API.

```bash title="VLM Embedding Model Configuration"
# OpenAI embeddings
export XBERG_VLM_EMBEDDING_MODEL=openai/text-embedding-3-small

# Cohere embeddings
export XBERG_VLM_EMBEDDING_MODEL=cohere/embed-english-v3.0
```

**Note**: When `api_key` is not set in config, liter-llm falls back to provider-standard environment variables (for example, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`).

### XBERG_EMBEDDING_PLUGIN_NAME

**Type**: `String`
**Default**: unset

Select an already-registered in-process embedding backend by name. Use this to route embedding generation through a custom registered plugin instead of a local ONNX model or a provider-hosted model.

```bash title="Embedding Plugin Selection"
export XBERG_EMBEDDING_PLUGIN_NAME=my-embedder
```

**Note**: Mutually exclusive with `XBERG_VLM_EMBEDDING_MODEL` — setting both is rejected. Must not be empty.

| Variable                      | Description                                                                         | Example                         |
| ----------------------------- | ----------------------------------------------------------------------------------- | ------------------------------- |
| `XBERG_LLM_MODEL`             | Default LLM model for structured extraction                                         | `openai/gpt-4o-mini`            |
| `XBERG_LLM_API_KEY`           | Xberg-wide API key for LLM stages (see above for which stages each command reaches) | `sk-...`                        |
| `XBERG_LLM_BASE_URL`          | Custom base URL for structured extraction provider                                  | `https://api.example.com`       |
| `XBERG_VLM_OCR_MODEL`         | VLM model for vision-based OCR                                                      | `openai/gpt-4o`                 |
| `XBERG_VLM_EMBEDDING_MODEL`   | LLM model for provider-hosted embeddings                                            | `openai/text-embedding-3-small` |
| `XBERG_EMBEDDING_PLUGIN_NAME` | Registered in-process embedding backend name                                        | `my-embedder`                   |

---

## Testing Variables

Variables for development, testing, and quality assurance.

### XBERG_RUN_FULL_OCR

**Type**: `Boolean` (presence check: set to any value to enable)
**Default**: Disabled (skips expensive tests)
**Status**: Testing only

Enable expensive OCR quality tests. These tests perform full OCR on large documents and are slow (can take minutes).

```bash title="Enable Full OCR Tests"
# Skip expensive OCR tests (default, fast test runs)
# unset XBERG_RUN_FULL_OCR

# Run full OCR quality tests
export XBERG_RUN_FULL_OCR=1

# In test output:
# test test_ocr_quality_multi_page_consistency ... SKIPPED
# Skipping test_ocr_quality_multi_page_consistency: set XBERG_RUN_FULL_OCR=1 to enable
```

**Warning**:

- These tests can take 10+ minutes
- Require OCR backends to be installed and working
- Produce large temporary files
- Use only in CI/CD for comprehensive validation

## Docker Compose Examples

### Basic Configuration

```yaml title="Docker Compose - Basic Setup"
version: "3.8"
services:
  xberg:
    image: xberg:latest
    command: serve # without --host and --port, so XBERG_HOST and XBERG_PORT apply
    ports:
      - "3000:8000" # the image healthcheck probes port 8000 inside the container
    environment:
      XBERG_HOST: "0.0.0.0"
      XBERG_API_TOKEN: "${XBERG_API_TOKEN:?set XBERG_API_TOKEN}"
      XBERG_PORT: "8000"
      XBERG_OCR_LANGUAGE: "eng"
      XBERG_CACHE_ENABLED: "true"
```

### Production Configuration

```yaml title="Docker Compose - Production Setup"
version: "3.8"
services:
  xberg:
    image: xberg:latest
    command: serve # without --host and --port, so XBERG_HOST and XBERG_PORT apply
    ports:
      - "8000:8000"
    volumes:
      - xberg_cache:/data/cache
    environment:
      # OCR, chunking and token reduction variables apply only to sections the mounted config file has.
      XBERG_HOST: "0.0.0.0"
      XBERG_API_TOKEN: "${XBERG_API_TOKEN:?set XBERG_API_TOKEN}"
      XBERG_PORT: "8000"
      XBERG_CORS_ORIGINS: "https://app.example.com, https://admin.example.com"
      XBERG_MAX_REQUEST_BODY_BYTES: "209715200" # 200 MB
      XBERG_MAX_MULTIPART_FIELD_BYTES: "209715200"
      XBERG_CACHE_DIR: "/data/cache"
      XBERG_OCR_LANGUAGE: "eng"
      XBERG_OCR_BACKEND: "tesseract"
      XBERG_CHUNKING_MAX_SIZE: "2000"
      XBERG_CHUNKING_OVERLAP: "300"
      XBERG_TOKEN_REDUCTION_MODE: "moderate"

volumes:
  xberg_cache:
    driver: local
```

### Multilingual Configuration

```yaml title="Docker Compose - Multilingual Setup"
version: "3.8"
services:
  xberg:
    image: xberg:latest
    command: serve # without --host and --port, so XBERG_HOST and XBERG_PORT apply
    ports:
      - "8000:8000"
    environment:
      # The OCR variables apply only when the server's config file has an [ocr] table.
      XBERG_HOST: "0.0.0.0"
      XBERG_API_TOKEN: "${XBERG_API_TOKEN:?set XBERG_API_TOKEN}"
      XBERG_PORT: "8000"
      XBERG_OCR_BACKEND: "paddleocr" # Fast multilingual OCR
      XBERG_OCR_LANGUAGE: "fra" # French
      XBERG_CACHE_ENABLED: "true"
```

### Development Configuration

```yaml title="Docker Compose - Development Setup"
version: "3.8"
services:
  xberg:
    image: xberg:latest
    command: serve # without --host and --port, so XBERG_HOST and XBERG_PORT apply
    ports:
      - "127.0.0.1:8000:8000" # reachable from this machine only
    environment:
      XBERG_HOST: "0.0.0.0"
      XBERG_API_TOKEN: "${XBERG_API_TOKEN:?set XBERG_API_TOKEN}"
      XBERG_PORT: "8000"
      XBERG_CACHE_ENABLED: "false" # Disable for fresh testing
      XBERG_CI_DEBUG: "1" # Enable debug output
      RUST_LOG: "xberg::pdf::ocr=debug" # OCR gate diagnostics (was XBERG_DEBUG_OCR)
      XBERG_CACHE_DIR: "/tmp/xberg"
```

## Environment Variable Loading Order

In the Rust library no variable is read into a config until you call `apply_env_overrides()`. `serve`, `mcp` and
`doctor` call it in this order:

1. Load the configuration file (TOML/YAML/JSON)
2. Apply the environment variables with `apply_env_overrides()`
3. Validate the result

A variable therefore wins over the file:

```rust title="Rust - Applying Environment Overrides"
let mut config = ExtractionConfig::from_file("xberg.toml")?;
config.apply_env_overrides()?;  // Overrides file values
```

## Common Patterns

### Using with Config Files

Combine files with environment overrides for flexibility:

```bash title="Combining Config Files with Env Overrides"
# Load base config from file
# Override specific values for this deployment
export XBERG_OCR_LANGUAGE=deu
export XBERG_CACHE_DIR=/mnt/cache
xberg serve --config xberg.toml
```

### Shell Script Initialization

```bash title="Environment-Based Shell Script"
#!/bin/bash
# Load deployment-specific settings

if [ "$ENVIRONMENT" = "production" ]; then
  export XBERG_HOST="0.0.0.0"
  export XBERG_API_TOKEN="${XBERG_API_TOKEN:?set XBERG_API_TOKEN}"
  export XBERG_CORS_ORIGINS="https://app.example.com"
  export XBERG_CACHE_ENABLED="true"
  export XBERG_MAX_REQUEST_BODY_BYTES=$((200 * 1048576))
  export XBERG_MAX_MULTIPART_FIELD_BYTES=$((200 * 1048576))
elif [ "$ENVIRONMENT" = "development" ]; then
  export XBERG_HOST="127.0.0.1"
  export XBERG_CACHE_ENABLED="false"
  export XBERG_CI_DEBUG="1"
fi

xberg serve
```

### Container Environment Block

```yaml title="container-env.yaml"
environment:
  XBERG_HOST: "0.0.0.0"
  XBERG_API_TOKEN: "${XBERG_API_TOKEN:?set XBERG_API_TOKEN}"
  XBERG_PORT: "8000"
  XBERG_CORS_ORIGINS: "https://api.example.com"
  XBERG_CACHE_DIR: "/data/cache"
  XBERG_OCR_BACKEND: "tesseract"
  XBERG_TOKEN_REDUCTION_MODE: "moderate"
volumes:
  - source: xberg-cache
    target: /data/cache
```

## ONNX Runtime Configuration

### ORT_DYLIB_PATH

**Type**: `String`
**Default**: Not set (bundled CPU ONNX Runtime is used)

Path to a custom ONNX Runtime shared library. Set this to use a GPU-enabled ONNX Runtime instead of the bundled CPU-only version.

From 2.0 the library must be ONNX Runtime 1.24 or newer; v1.5.5 artifacts need 1.18 or newer.

Required for GPU acceleration (`cuda`, `tensorrt`) with PaddleOCR, layout detection, embeddings, and document orientation detection.

```bash title="GPU Acceleration Setup"
# Linux — using ONNX Runtime GPU release
export ORT_DYLIB_PATH=/usr/local/lib/libonnxruntime.so

# Linux — using pip-installed onnxruntime-gpu
export ORT_DYLIB_PATH=$(python -c "import onnxruntime; print(onnxruntime.__path__[0])")/capi/libonnxruntime.so

# macOS — using Homebrew
export ORT_DYLIB_PATH=/opt/homebrew/lib/libonnxruntime.dylib

# Windows
set ORT_DYLIB_PATH=C:\path\to\onnxruntime.dll
```

Builds that link ONNX Runtime (the language packages, `cargo install xberg-cli`, the Windows CLI) use the linked CPU runtime when this is not set.

Builds that load ONNX Runtime dynamically (the Linux glibc and macOS CLI release archives, and the `core`/`full` Docker images) load it the first time a model runs, never at startup, from the first of:

1. `ORT_DYLIB_PATH`, when set and non-empty. A path that does not load is an error; Xberg does not fall back to another library. The CLI and Docker images require an absolute path.
2. `libonnxruntime.so` (or `libonnxruntime.so.1`) / `libonnxruntime.dylib` / `onnxruntime.dll` in the directory of the `xberg` executable (the CLI), symlinks resolved, then in `<prefix>/lib` when that directory is `<prefix>/bin`.
3. The system locations `/usr/lib`, `/usr/local/lib`, `/usr/lib/{x86_64,aarch64}-linux-gnu` (Linux), `/opt/homebrew/lib`, `/usr/local/lib` (macOS), `C:\Program Files\onnxruntime\bin`, `C:\Windows\System32` (Windows).

A file found in steps 2 and 3 is loaded only if it and its directory are owned by root or the current user and are not writable by other users (group write is accepted only through your own private group, as umask 002 systems create files); a file that fails this check, or does not load, is skipped. If nothing loads, the model operation fails with an error listing every path searched and every file skipped. The CLI and Docker images never consult the current directory or the dynamic loader's search path.

### XBERG_ORT_EP

**Type**: `String`
**Default**: unset (uses the configured or auto-selected provider)
**Valid Values**: `cpu`, `coreml`, `cuda`, `tensorrt`, `auto`

Force the ONNX Runtime execution provider across these ORT subsystems (layout detection, embeddings, PaddleOCR, reranker, auto-rotate, transcription, formula recognition, GLiNER NER, local classification, local captioning). Overrides the configured provider, so operators can switch or A/B an EP without a recompile.

An unset or blank value means no override. The value is matched without regard to case or surrounding space. For the subsystems listed above, any other unrecognised value is an error when a model session is built; the Sceptre OCR models do not read this variable.

```bash title="Force Execution Provider"
# Force CPU
export XBERG_ORT_EP=cpu

# Force CoreML (macOS)
export XBERG_ORT_EP=coreml
```

Non-CPU providers require an ONNX Runtime build that includes the provider (see `ORT_DYLIB_PATH`).

### XBERG_PADDLE_DETECTOR_MEMORY_PATTERN

**Type**: `String`
**Default**: unset (use the process-wide ORT session setting)
**Valid Values**: `off`, `on`

Set this to `off` to skip ONNX Runtime memory patterns for PaddleOCR's detector when the resolved provider is
explicitly CPU. For example, run with `XBERG_ORT_EP=cpu XBERG_PADDLE_DETECTOR_MEMORY_PATTERN=off`.
The same setting applies when Tesseract falls back to PaddleOCR. An unset, blank, or `on` value follows the
process-wide setting, including a process-wide opt-out. The override keeps the detector size limit, recognizer,
classifier, and CPU arena settings. Tract reads and other execution providers keep their existing behavior.
PaddleOCR with ORT rejects unrecognised values.

### XBERG_ORT_SESSIONS_PER_MODEL

**Type**: `integer`
**Default**: `1`
**Valid Values**: `1` to `16` (values below 1, negative ones included, are raised to 1; values above 16 are clamped to 16)

Number of ONNX Runtime sessions each pooled model (dense embedding, reranker, sparse embedding, late interaction or Whisper transcription) is served by. Concurrent requests for one model run in parallel across its sessions instead of queueing on one. The sessions of a model share one `PrepackedWeights` container and the model initializers they can share (raw or external tensor data of the supported numeric types), so those weights exist once; each session still holds its own model graph and any remaining initializers, so resident memory grows with the count. The default of `1` is the historical single session per model.

The count is read when a model is loaded. Changing it clears the engine caches, so loaded engines rebuild on next use; a caller still holding an engine keeps its old sessions. In Rust and every language binding, `set_ort_sessions_per_model` overrides this variable for the rest of the process.

```bash title="Two sessions per embedding model"
export XBERG_ORT_SESSIONS_PER_MODEL=2
```

### XBERG_COREML_FORMAT

**Type**: `String`
**Default**: unset (ORT default, `neuralnetwork`)
**Valid Values**: `mlprogram`, `neuralnetwork` (`nn`)

Select the CoreML model format when the CoreML execution provider is active. Unknown values are ignored with a warning.

```bash title="CoreML Model Format"
export XBERG_COREML_FORMAT=mlprogram
```

### XBERG_COREML_UNITS

**Type**: `String`
**Default**: unset (ORT default, `all`)
**Valid Values**: `all`, `cpu_and_ne`, `cpu_and_gpu`, `cpu_only`

Select the CoreML compute units when the CoreML execution provider is active. Unknown values are ignored with a warning.

```bash title="CoreML Compute Units"
# CPU and Neural Engine only
export XBERG_COREML_UNITS=cpu_and_ne
```

## PDF Backend Configuration

### PDFIUM_DYNAMIC_LIB_PATH

**Type**: `String` (directory path)
**Default**: Not set (the system library search path is used)

Directory containing the platform `libpdfium` shared library, read when
`PdfBackend::Pdfium` is selected. Xberg compiles the pdfium engine into the Python, Node,
PHP, Ruby and Elixir packages for Linux and Apple Silicon but never bundles the library
itself, so this is how you supply it.

```bash title="Pdfium Setup"
# Linux / macOS — directory, not the file itself
export PDFIUM_DYNAMIC_LIB_PATH=/usr/local/lib

# Windows
set PDFIUM_DYNAMIC_LIB_PATH=C:\path\to\pdfium\bin
```

Use pdfium release **7678**, the release Xberg is tested against. Symbols
are resolved at `dlopen` time, so a mismatched library can abort the process rather than
raise an error.

`PDFIUM_STATIC_LIB_PATH` is the build-time alternative: a Rust project building from source
can link pdfium statically instead of loading it at run time. Set it to the directory holding
`libpdfium.a` and enable the `static` feature of `pdfium-render` from your own manifest:

```toml title="Cargo.toml"
xberg = { version = "2", features = ["pdf", "pdf-pdfium"] }
pdfium-render = { version = "0.9.8", default-features = false, features = ["static"] }
```

Both are required; with only one of them the build fails to compile. Xberg links the C++
runtime. On musl targets the directory must also hold `libstdc++.a`.

See [Pdfium PDF backend](/getting-started/installation/#pdfium-pdf-backend) for the full
setup and the platforms it is unavailable on.

## See Also

- [Configuration Guide](/reference/configuration/) - Detailed configuration file format and options
- [File Size Limits](/reference/file-size-limits/) - Upload and processing limits
- [Types Reference](/reference/types/) - API type definitions and structures

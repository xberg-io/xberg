# Xberg Temporal

**Distributed, durable document-intelligence engine powered by Rust, Temporal, and S3/MinIO.**

Xberg Temporal takes the full [Xberg](https://xberg.io) Rust document-intelligence core — **112+ formats**, **426 Tree-Sitter code languages**, PDF (native + optional PDFium), Office, HTML, Archives, URL crawling, OCR (Tesseract, PaddleOCR, Sceptre, Candle VLM / DeepSeek-OCR / GLM-OCR, remote VLM), Layout & Tables, ONNX/LLM Embeddings, Reranking, `liter-llm` structured extraction, PII Redaction, and Transcription — and replaces its monolithic in-process execution with **Temporal Workflows & Activities** backed by **S3/MinIO** object storage.

> **How this fork differs from upstream Xberg**
> - **Temporal extraction pipeline.** Document, batch, archive, and URL extraction run on Temporal workers, including configured chunking and embeddings. Async jobs use Temporal for lifecycle management and S3/MinIO for results and shared caching.
> - **Pure Rust server/worker/CLI/MCP repository:** Polyglot language bindings (`py`, `node`, `php`, `wasm`, `ffi`, `jni`, `packages/*`, `cli-proxy/`, `alef.toml`, non-Rust `e2e/`) are stripped. Other languages interact cleanly via the **REST API**, **MCP server**, or **directly via Temporal workflows** in any Temporal SDK.
> - **Both raw uploads and `s3://` URIs:** API, CLI, and MCP accept raw file uploads (auto-staged to `inputs/{blake3}`) and direct `s3://bucket/key` URIs.

---

## Architecture

```mermaid
flowchart TD
    subgraph Ingress["Clients & Entrypoints"]
        API["REST API (xberg serve)"]
        CLI["CLI (xberg extract / batch / chunk / embed)"]
        MCP["MCP Server (xberg mcp stdio / HTTP)"]
        EXT["Any Temporal Service (Python / Go / TS / Java / Rust)"]
    end

    S3[("S3 / MinIO Object Store\ninputs/ · runs/ · results/ · cache/v1/")]
    T["Temporal Cluster\n(Durable State · Retries · Queries · Cancellation)"]

    subgraph Workers["Scalable Rust Workers (xberg worker)"]
        W_CPU["xberg-cpu\nIngest · Native Extract · Archives · URLs · PostProcess/Redact · Chunk"]
        W_OCR["xberg-ocr\nPDF/Image OCR · Layout · Candle VLM · Transcription"]
        W_LLM["xberg-llm\nliter-llm Structured Extraction · VLM Escalation"]
        W_EMB["xberg-embed\nONNX/API Embeddings · Reranking · Finalize"]
    end

    API & CLI & MCP & EXT -->|"Stage raw bytes or pass s3:// URI"| S3
    API & CLI & MCP & EXT -->|"Start / Query / Cancel Workflows"| T
    T <--> W_CPU & W_OCR & W_LLM & W_EMB
    W_CPU & W_OCR & W_LLM & W_EMB <-->|"Snapshots, Offloaded Images, Results & Cache"| S3
```

- **Temporal holds control state only:** stage progress, routing/fan-out plans, retries, heartbeats, cancellation, and S3 object pointers. No raw documents or images pass through Temporal's gRPC history.
- **S3/MinIO holds all payloads:** content-addressed inputs (`inputs/{blake3}`), lossless zstd-compressed intermediate snapshots (`runs/{wf_id}/{run_id}/`), offloaded embedded images, final results (`results/{wf_id}/result.json`), and shared worker cache (`cache/v1/{hash}.zst`).

---

## Quick Start

### 1. Prerequisites
- **Rust toolchain:** stable (1.99+, Rust 2024 edition), plus `cmake`, `g++`, `clang`, `pkg-config` for `--features all`
- **Temporal Server** (local dev server, self-hosted cluster, or Temporal Cloud)
- **S3 or MinIO** bucket (created ahead of time)

### 2. Configure Environment (`.env`)
Copy [.env.example](.env.example) to `.env` (gitignored) and set your Temporal and S3/MinIO coordinates:

```env
TEMPORAL_ADDRESS=http://127.0.0.1:7233
TEMPORAL_NAMESPACE=default
TEMPORAL_TLS_ENABLED=false
TEMPORAL_API_KEY=

S3_ENDPOINT=http://127.0.0.1:9000
S3_BUCKET=xberg
S3_REGION=us-east-1
S3_ACCESS_KEY_ID=minioadmin
S3_SECRET_ACCESS_KEY=minioadmin
S3_ALLOW_HTTP=true
S3_PREFIX=
```

### 3. Build `xberg`
```bash
# Full feature set (all formats, Tesseract/Paddle/Sceptre/Candle VLM OCR,
# layout detection, ONNX embeddings, liter-llm, redaction, transcription,
# tree-sitter, REST API, MCP)
cargo build --release -p xberg-cli --features all

# Slim pure-Rust build without native ONNX/Tesseract (fast compile)
cargo build --release -p xberg-cli --no-default-features \
  --features "formats-no-heic,analysis,api,mcp,mcp-http,core-cli,redaction"
```

### 4. Start Workers & Entrypoints
```bash
# Start a worker polling all queues (or split by workload across machines)
./target/release/xberg worker --queues all
# Or independently scaled pools:
# ./target/release/xberg worker --queues cpu
# ./target/release/xberg worker --queues ocr
# ./target/release/xberg worker --queues llm
# ./target/release/xberg worker --queues embed

# Start REST API server (optional: pass --config xberg.toml for server-wide defaults)
XBERG_API_TOKEN=change-me ./target/release/xberg serve --host 0.0.0.0 --port 8000

# Optional: start MCP HTTP server for AI agents
XBERG_API_TOKEN=change-me ./target/release/xberg mcp --transport http --host 0.0.0.0 --port 8001
```

---

## Using Xberg Temporal

### REST API
```bash
# 1. Sync extraction via raw file upload (auto-staged to S3/MinIO)
curl -X POST http://localhost:8000/extract \
  -H "Authorization: Bearer change-me" \
  -F "files=@document.pdf"

# 2. Sync extraction directly from S3/MinIO (zero double-upload)
curl -X POST http://localhost:8000/extract-s3 \
  -H "Authorization: Bearer change-me" \
  -H "Content-Type: application/json" \
  -d '{"s3_uri":"s3://xberg/inputs/report.pdf","config":{"output_format":"markdown"}}'

# 3. Async extraction (returns Temporal workflow job_id immediately)
curl -X POST http://localhost:8000/extract-async \
  -H "Authorization: Bearer change-me" \
  -F "files=@archive.zip"

# Poll status / fetch result / cancel
curl -H "Authorization: Bearer change-me" http://localhost:8000/jobs/<job_id>
curl -X DELETE -H "Authorization: Bearer change-me" http://localhost:8000/jobs/<job_id>

# 4. Shared S3/MinIO cache management
curl -H "Authorization: Bearer change-me" http://localhost:8000/cache/stats
curl -X DELETE -H "Authorization: Bearer change-me" http://localhost:8000/cache/clear
```

### CLI
```bash
# Single file, S3 URI, or HTTP(S) URL
xberg extract report.pdf --format json
xberg extract s3://xberg/inputs/scan.png --config-json '{"ocr":{"backend":"tesseract","language":["eng"]}}'
xberg extract --url https://example.com --format markdown

# Async job lifecycle
xberg extract huge.zip --async
xberg job status <workflow_id> --result
xberg job cancel <workflow_id>

# Batch extraction (child-workflow fan-out across workers)
xberg batch docs/*.pdf scans/*.png bundle.zip --format json

# Standalone chunking & ONNX embeddings via Temporal
cat notes.txt | xberg chunk --chunk-size 500 --chunk-overlap 50
xberg embed --text "Temporal orchestrates durable workflows." --preset fast

# Shared S3/MinIO cache stats & clear
xberg cache stats
xberg cache clear
```

### MCP Server (AI Agents)
- **stdio:** configure your MCP client to run `xberg mcp`
- **HTTP:** point your MCP client at `http://<host>:8001/mcp` (`xberg mcp --transport http`)

### Direct Temporal Invocation (From Python / TypeScript / Go / Java / Rust)
Services already running Temporal can invoke Xberg workflows directly on task queue `xberg-cpu` without going through HTTP:

- `xberg.DocumentExtractionWorkflow`
- `xberg.BatchExtractionWorkflow`
- `xberg.UrlIngestionWorkflow`
- `xberg.ChunkTextWorkflow`
- `xberg.EmbedTextWorkflow`

Use `XbergTemporalClient` or the REST, CLI, and MCP entrypoints for requests containing inline credentials. Those clients place configuration-bearing payloads in the configured object store. Direct invocations using the standard Temporal converter place the submitted arguments in workflow history.

```python
result = await temporal_client.execute_workflow(
    "xberg.DocumentExtractionWorkflow",
    {
        "input_s3_uri": "s3://xberg/inputs/invoice.pdf",
        "declared_mime": "application/pdf",
        "filename": "invoice.pdf",
        "config": {
            "output_format": "markdown",
            "ocr": {"backend": "paddle-ocr", "language": ["eng"]},
        },
        "layout_pages": None,
    },
    id="extract-invoice-123",
    task_queue="xberg-cpu",
)
# Read the final ExtractionResult JSON from result["result_s3_uri"] in S3/MinIO.
```

---

## Configuration (`xberg.toml`), OCR Backends & Output Formats

By default, Xberg requires **zero configuration**: it auto-detects file formats, extracts native PDF text when present, and automatically falls back to OCR (`tesseract`, `eng`) for scanned PDFs and images (`ocr_strategy = "auto"`). Optional AI stages (VLMs, LLMs, embeddings, chunking, redaction) stay off until configured.

Set server-wide defaults in `xberg.toml` (pass `--config xberg.toml` to `xberg serve` / `xberg mcp`) so users don't need to send config on every call:

```toml
output_format = "markdown"          # "plain" | "markdown" | "html" | "djot" | "json" | "doctags"
ocr_strategy = "auto"               # "auto" (OCR scanned pages only) or set force_ocr = true

[ocr]
# Built-in backends:
#   "tesseract" | "paddle-ocr" | "sceptre" | "vlm" | "deepseek-api" | "aws-textract" | "gcp-documentai"
#   "candle-trocr" | "candle-paddleocr-vl" | "candle-glm-ocr" | "candle-deepseek-ocr"
backend = "tesseract"
language = ["eng"]
output_format = "markdown"

# Optional: emit structured word/line bounding boxes & confidences
# [ocr.element_config]
# include_elements = true
# min_level = "word"

# Optional: Tesseract raw output format ("text" | "markdown" | "hocr" | "tsv")
# [ocr.tesseract_config]
# output_format = "hocr"
```

### Example: DeepSeek-OCR (Hosted DeepSeek OCR API, Local Candle, or Remote vLLM/Ollama)
```toml
# Option A: Official DeepSeek hosted OCR API (POST https://api.deepseek.com/v1/tools/ocr)
# Set DEEPSEEK_API_KEY in `.env` (or pass api_key in backend_options).
[ocr]
backend = "deepseek-api"
language = ["eng"]

[ocr.backend_options]
purpose = "rich_layout_recognition" # "text_recognition" (default) | "rich_layout_recognition"
# base_url = "https://api.deepseek.com" # optional base URL override (or DEEPSEEK_BASE_URL)
# endpoint_url = "https://..."          # optional exact URL override (or DEEPSEEK_OCR_URL)
# timeout_secs = 300
```

```toml
# Option B: Local pure-Rust Candle DeepSeek-OCR inside `xberg-ocr` workers
[ocr]
backend = "candle-deepseek-ocr"
language = ["eng"]

[ocr.backend_options]
device = "auto"                     # "auto" | "cpu" | "cuda" | "metal"
dtype = "auto"                      # "auto" | "f32" | "f16" | "bf16"
version = 2                         # 1 or 2
model_id = "deepseek-ai/DeepSeek-OCR"
# model_path = "/models/DeepSeek-OCR" # optional local directory override
```

```toml
# Option C: Remote DeepSeek-OCR / VLM served via vLLM, Ollama, or OpenAI-compatible gateway
[ocr]
backend = "vlm"
language = ["eng"]

[ocr.vlm_config]
model = "openai/deepseek-ai/DeepSeek-OCR"
base_url = "http://gpu-host:8000/v1"
api_key = "EMPTY"
```

### Example: AWS Textract & Google Cloud Document AI
```toml
# AWS Textract (`DetectDocumentText` or `AnalyzeDocument` with TABLES/FORMS/LAYOUT)
# Auth: env vars, ~/.aws/credentials + ~/.aws/config (AWS_PROFILE), EKS IRSA, ECS, or EC2 IMDSv2
[ocr]
backend = "aws-textract"
language = ["eng"]

[ocr.backend_options]
region = "us-east-1"
operation = "analyze_document"      # "detect_document_text" (default) | "analyze_document"
feature_types = ["TABLES", "FORMS"] # used by analyze_document
```

```toml
# Google Cloud Document AI (`processDocument`)
# Auth: bearer token, GOOGLE_APPLICATION_CREDENTIALS (service_account / authorized_user / external_account WIF),
#       local gcloud ADC (~/.config/gcloud/application_default_credentials.json), or GKE/GCE/Cloud Run ADC
[ocr]
backend = "gcp-documentai"
language = ["eng"]

[ocr.backend_options]
project_id = "my-gcp-project"       # or GCP_DOCUMENTAI_PROJECT_ID / GOOGLE_CLOUD_PROJECT
location = "us"                     # "us" | "eu" | "asia" (or GCP_DOCUMENTAI_LOCATION)
processor_id = "1234567890abcdef"   # or GCP_DOCUMENTAI_PROCESSOR_ID
skip_human_review = true
```

---

## Deployment (Docker & Kubernetes)

- **Docker Compose:** See [docker/docker-compose.temporal.yml](docker/docker-compose.temporal.yml) and [docker/README.md](docker/README.md) to run separate `api`, `mcp`, `worker-cpu`, `worker-ocr`, `worker-llm`, and `worker-embed` containers against your Temporal + S3/MinIO cluster.
- **Kubernetes (Helm + WIF/IRSA Guide):** See [docs/KUBERNETES_DEPLOYMENT.md](docs/KUBERNETES_DEPLOYMENT.md) and [charts/xberg/README.md](charts/xberg/README.md) for production recipes covering EKS IRSA (AWS Textract + S3), GKE Workload Identity & non-GKE WIF (GCP Document AI), DeepSeek API, server-wide `xberg.toml` ConfigMaps, and per-queue worker HPAs.

---

## Extending Xberg & Documentation

- **[docs/KUBERNETES_DEPLOYMENT.md](docs/KUBERNETES_DEPLOYMENT.md)** — Production Kubernetes + Helm guide (EKS IRSA, GKE Workload Identity, cross-cloud GCP WIF, DeepSeek API, `xberg.toml` ConfigMap, worker HPA sizing).
- **[crates/xberg-temporal/README.md](crates/xberg-temporal/README.md)** — Temporal workflows, activities, task queues, S3 layout, custom plugins (`OcrBackend`, `DocumentExtractor`, `PostProcessor`, `Validator`, `EmbeddingBackend`, `Renderer`), and building custom worker binaries.
- **[crates/xberg-cli/README.md](crates/xberg-cli/README.md)** — Full CLI command reference (`extract`, `batch`, `worker`, `job`, `serve`, `mcp`, `chunk`, `embed`, `cache`, etc.).
- **[TEMPORAL_MIGRATION_PLAN.md](TEMPORAL_MIGRATION_PLAN.md)** — Architecture decisions, error classification, and completed migration checklist.
- **[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md)** & **[CONTRIBUTING.md](CONTRIBUTING.md)** — Supported Rust targets, build profiles, and local development workflow.

## License

MIT — see [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).

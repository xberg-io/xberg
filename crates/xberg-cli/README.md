# `xberg-cli`

Command-line interface, Temporal worker host, REST API server, and MCP server for **Xberg Temporal**.

All extraction, batch, archive, URL crawl, chunking, embedding, async job, and cache operations route exclusively through **Temporal** + **S3/MinIO** (configured via `.env` or environment variables; see [`.env.example`](../../.env.example)).

## Commands

| Command | Description |
|---|---|
| `xberg worker` | Start a Temporal worker (`--queues all` or `--queues cpu,ocr,llm,embed`) |
| `xberg serve` | Start the Temporal-backed REST API server (`--host`, `--port`, `--config xberg.toml`) |
| `xberg mcp` | Start the Temporal-backed MCP server (`stdio` default, or `--transport http --host ... --port ...`) |
| `xberg extract` | Extract a local file (auto-staged to S3), `s3://bucket/key` URI, or `--url https://...` (`--async` supported) |
| `xberg batch` | Extract multiple heterogeneous files/URIs via `BatchExtractionWorkflow` fan-out |
| `xberg job` | Inspect or cancel async Temporal extraction workflows (`xberg job status <id> [--result]`, `xberg job cancel <id>`) |
| `xberg chunk` | Run standalone text chunking via `ChunkTextWorkflow` |
| `xberg embed` | Generate embeddings via `EmbedTextWorkflow` on `xberg-embed` (`--preset fast\|balanced\|quality\|multilingual` or `--provider llm`) |
| `xberg cache` | Manage shared S3/MinIO cache (`stats`, `clear`) and local model cache (`warm`, `manifest`) |
| `xberg detect` | Detect MIME type of a file |
| `xberg formats` | List all supported document formats |
| `xberg tree-sitter` | Manage Tree-Sitter grammar parsers (`download`, `list`, `cache-dir`, `clean`) |
| `xberg doctor` | Diagnose configured backends and runtime dependencies |
| `xberg api` | Export OpenAPI schema |
| `xberg completions` | Generate shell completions |
| `xberg version` | Show version information |

## Building from Source

```bash
# Full feature build (PDF + PDFium surface, Tesseract/Paddle/Sceptre/Candle VLM OCR,
# layout detection, ONNX embeddings, liter-llm, redaction, NER, summarization,
# transcription, tree-sitter, HEIC, REST API, MCP)
cargo build --release -p xberg-cli --features all

# Slim pure-Rust build (no native ONNX/Tesseract)
cargo build --release -p xberg-cli --no-default-features \
  --features "formats-no-heic,analysis,api,mcp,mcp-http,core-cli,redaction"
```

## Common Examples

```bash
# Start multi-queue worker + API server
xberg worker --queues all
XBERG_API_TOKEN=secret xberg serve --config xberg.toml --host 0.0.0.0 --port 8000

# Extract local file, S3 object, or URL
xberg extract document.pdf --format json
xberg extract s3://xberg/inputs/scan.png --config-json '{"ocr":{"backend":"tesseract","language":["eng"]}}'
xberg extract --url https://example.com --format markdown

# Async submission & polling
xberg extract large-archive.zip --async
xberg job status xberg-doc-... --result
xberg job cancel xberg-doc-...

# Batch extraction, chunking, embeddings, and cache
xberg batch *.pdf *.png --format json
cat notes.txt | xberg chunk --chunk-size 500 --chunk-overlap 50
xberg embed --text "Hello Temporal" --preset fast
xberg cache stats
xberg cache clear
```

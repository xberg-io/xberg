# `xberg-temporal`

Temporal workflow orchestration and S3/MinIO object-storage pipeline for [Xberg](../../README.md), built on the official Temporal Rust SDK (`temporalio-sdk` 1.x) and `object_store`.

## Architecture & Workflows

All workflows are started on the `xberg-cpu` task queue and dynamically dispatch activities across four specialized queues:

| Task Queue (env override) | Responsibilities |
|---|---|
| `xberg-cpu` (`XBERG_QUEUE_CPU`) | Ingest/plan, native document extraction, archive unpack/merge, URL fetch/merge, atomic post-processing/redaction/rendering, standalone chunking |
| `xberg-ocr` (`XBERG_QUEUE_OCR`) | PDF/image OCR (Tesseract, PaddleOCR, Sceptre, Candle VLM, remote VLM), layout detection, embedded-image OCR, audio transcription |
| `xberg-llm` (`XBERG_QUEUE_LLM`) | `liter-llm` schema-driven structured extraction (independent rate-limit/5xx retry policy) |
| `xberg-embed` (`XBERG_QUEUE_EMBED`) | Finalization with ONNX/API embeddings, reranking, and standalone `EmbedTextWorkflow` |

### Registered Workflows
- **`xberg.DocumentExtractionWorkflow`** (`ExtractionWorkflowInput` → `ExtractionWorkflowOutput`)
  - 6-stage pipeline: `ingest_and_plan` → `extract_format` (or recursive archive fan-out via `unpack_archive` + child `DocumentExtractionWorkflow`s + `merge_archive_children`) → conditional `process_embedded_images` → atomic `postprocess_redact_render` → conditional `structured_llm_extract` → `chunk_embed_finalize`.
  - Exposes live Temporal Query **`get_progress`** (`WorkflowProgressState`).
- **`xberg.BatchExtractionWorkflow`** (`BatchExtractionWorkflowInput` → `BatchExtractionWorkflowOutput`)
  - Bounded-concurrency child-workflow fan-out over `DocumentExtractionWorkflow`.
- **`xberg.UrlIngestionWorkflow`** (`UrlIngestionWorkflowInput` → `UrlIngestionWorkflowOutput`)
  - Fetches/crawls `http://`/`https://` URLs via `crawlberg`, stages responses to S3/MinIO, runs child `DocumentExtractionWorkflow`s, and merges results with `source_url` & HTTP status metadata.
- **`xberg.ChunkTextWorkflow`** (`ChunkTextWorkflowInput` → `ChunkTextWorkflowOutput`)
- **`xberg.EmbedTextWorkflow`** (`EmbedTextWorkflowInput` → `EmbedTextWorkflowOutput`)

### S3 / MinIO Object Layout
- `inputs/{blake3_hex}` — Content-addressed raw uploaded inputs
- `runs/{workflow_id}/{run_id}/extract.snap.zst` — Lossless MessagePack (`rmp-serde`) + `zstd` intermediate `PipelineSnapshot` (preserves all `#[serde(skip)]` internal fields)
- `runs/{workflow_id}/{run_id}/images/{index}.bin` — Offloaded binary `ExtractedImage.data` blobs
- `results/{workflow_id}/result.json` — Final serialized `ExtractionResult`
- `cache/v1/{cache_key}.zst` — Shared content-addressed extraction cache across all workers

### Error Classification & Durability
Defined in [src/error.rs](src/error.rs):
- **Non-retryable (fail fast):** `Validation`, `UnsupportedFormat`, `Parsing`, `SecurityLimitExceeded`, `MissingDependency`, plugin configuration errors.
- **Retryable (backoff + retry from last S3 snapshot):** `Io`, S3/MinIO transient errors, HTTP/URL 5xx/timeouts, `liter-llm` 429/5xx/network errors, transient OCR/runtime failures, and worker crashes/OOMs (detected via periodic activity heartbeats).
- **Cancellation:** Temporal workflow/activity cancellation is propagated into `ExtractionConfig::cancel_token`.

---

## Extending Xberg with Custom Plugins & Workers

Xberg's plugin registries (`xberg::plugins::register_*`) work seamlessly inside Temporal workers without modifying any workflow code:
- `OcrBackend` (`register_ocr_backend`) — e.g., Surya OCR, AWS Textract, custom vLLM/Ollama service
- `DocumentExtractor` (`register_document_extractor`) — custom format parsers
- `PostProcessor` (`register_post_processor`) — `Early` / `Middle` / `Late` transformations
- `Validator` (`register_validator`) — fail-fast quality gates
- `EmbeddingBackend` (`register_embedding_backend`), `RerankerBackend`, `TokenizerBackend`, `Renderer`

### Example: Custom Worker Binary with a Custom OCR Backend
```rust
use std::borrow::Cow;
use std::sync::Arc;
use async_trait::async_trait;
use xberg::core::config::OcrConfig;
use xberg::plugins::{OcrBackend, OcrBackendType, Plugin, register_ocr_backend};
use xberg::types::ExtractedDocument;
use xberg::{Result, XbergError};
use xberg_temporal::{RuntimeConfig, run_worker};

struct CustomHttpOcr {
    endpoint: String,
    http: reqwest::Client,
}

impl Plugin for CustomHttpOcr {
    fn name(&self) -> &str { "surya-ocr" }
    fn version(&self) -> String { "1.0.0".to_string() }
    fn initialize(&self) -> Result<()> { Ok(()) }
    fn shutdown(&self) -> Result<()> { Ok(()) }
}

#[async_trait]
impl OcrBackend for CustomHttpOcr {
    async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> Result<ExtractedDocument> {
        let resp = self
            .http
            .post(format!("{}/ocr", self.endpoint))
            .query(&[("lang", config.language.join(","))])
            .body(image_bytes.to_vec())
            .send()
            .await
            .map_err(|e| XbergError::Other(format!("surya-ocr request failed: {e}")))?;

        let text = resp
            .text()
            .await
            .map_err(|e| XbergError::Other(format!("surya-ocr response error: {e}")))?;

        let mut doc = ExtractedDocument::default();
        doc.content = text;
        doc.mime_type = Cow::Borrowed("text/plain");
        Ok(doc)
    }

    fn supports_language(&self, _lang: &str) -> bool { true }
    fn backend_type(&self) -> OcrBackendType { OcrBackendType::Custom }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    register_ocr_backend(Arc::new(CustomHttpOcr {
        endpoint: "http://surya-gpu:8090".to_string(),
        http: reqwest::Client::new(),
    }))?;

    let runtime = RuntimeConfig::from_env()?;
    run_worker(runtime, vec!["xberg-ocr".to_string()]).await?;
    Ok(())
}
```

Select it from any client via `{"ocr": {"backend": "surya-ocr", "language": ["eng"]}}`.

---

## Testing

```bash
# Unit tests (uses InMemory BlobStore, no external Temporal/MinIO needed)
cargo test -p xberg-temporal --lib

# Live end-to-end tests (requires running Temporal + S3/MinIO configured in .env)
cargo test -p xberg-temporal --test live_temporal_e2e -- --ignored --nocapture
```

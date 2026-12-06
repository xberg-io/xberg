# Xberg → Temporal Core Pipeline Migration Plan

> **Status:** Full-Pipeline & Full-Feature (`--features all`) Migration Complete & Live-Verified on branch `feat/temporal-pipeline` (11/11 live Temporal + MinIO checks passing)  
> **Target Stack:** Rust 2024 · Official Temporal Rust SDK (`temporalio-sdk` 1.x) · S3/MinIO (`object_store`)  
> **Scope:** Temporal-only core pipeline, keeping all extraction/ML features + REST API, CLI, and MCP entrypoints; stripping polyglot bindings, WASM, and mobile targets.

---

## 1. Locked-In Requirements & Design Decisions

| Decision | Choice |
|---|---|
| **Pipeline Execution** | **Temporal-only.** Replace the local monolithic orchestration in `crates/xberg/src/core/pipeline/mod.rs` and in-memory `crates/xberg/src/api/jobs.rs` with Temporal Workflows & Activities. |
| **Temporal SDK** | Official Temporal Rust SDK (`temporalio-sdk`, `temporalio-client`, `temporalio-macros`, `temporalio-common`). |
| **State vs. Data Split** | **Temporal State:** lightweight workflow status, stage progress, routing/fan-out plans, warnings, metrics, and S3 keys.<br>**S3 / MinIO:** raw uploaded files, offloaded embedded images, compressed intermediate `PipelineSnapshot`s, final `ExtractionResult`s, and content-addressed cache. |
| **Features Kept** | Full extraction & ML suite: 112 formats, 426 tree-sitter languages, native PDF + optional PDFium, Tesseract, PaddleOCR, Sceptre, Candle VLM OCR, Layout/Tables, Embeddings/Reranking, `liter-llm`, Transcription, URL crawling, Redaction, Chunking. |
| **Entrypoints Kept** | **REST API** (`xberg serve`), **CLI** (`xberg extract` / `xberg worker` / etc.), and **MCP server** — all routing exclusively through Temporal workflows. |
| **Input Modes** | Support **both** direct `s3://bucket/key` URIs and **raw file uploads** (auto-staged to S3/MinIO by the API/CLI/MCP ingress before starting the workflow). |
| **Stripped Surface** | Polyglot bindings (`crates/xberg-{py,node,php,wasm,ffi,jni}`, `packages/*`), `cli-proxy/`, non-Rust `e2e/`, `alef.toml`, WASM/mobile-only paths (`run_pipeline_sync`, `wasm-target`, `android-target`). |

---

## 2. Target Architecture

```mermaid
flowchart TD
    subgraph Ingress["Entrypoints (Raw Upload Staging or s3:// URI)"]
        API["REST API (xberg serve)"]
        CLI["CLI (xberg extract / batch)"]
        MCP["MCP Server"]
    end

    S3[("S3 / MinIO Object Store\ninputs/ · runs/ · results/ · cache/v1/")]
    T["Temporal Cluster\n(Workflow State · Queues · Retries · Queries)"]

    subgraph Workers["Scalable Rust Workers (xberg worker)"]
        W_CPU["Task Queue: xberg-cpu\nIngest/Plan · Native Extract · PostProcess/Redact/Render"]
        W_OCR["Task Queue: xberg-ocr\nPDF/Image OCR · Layout · Candle VLM · Transcription"]
        W_LLM["Task Queue: xberg-llm\nliter-llm Structured Extraction · VLM Escalation"]
        W_EMB["Task Queue: xberg-embed\nChunking · ONNX/API Embeddings · Reranking"]
    end

    API & CLI & MCP -->|"Stage raw bytes (if uploaded)"| S3
    API & CLI & MCP -->|"Start / Query / Cancel Workflow"| T
    T <--> W_CPU & W_OCR & W_LLM & W_EMB
    W_CPU & W_OCR & W_LLM & W_EMB <-->|"Read/Write Snapshots, Images & Cache"| S3
```

### 2.1 Workflow & Activity Stages

Keep fine-grained pure-CPU micro-steps grouped inside coarse Activities to avoid scheduling/S3 overhead while isolating failures, retries, and hardware profiles:

1. **`ingest_and_plan` (`xberg-cpu`)**
   - Validate `ExtractionConfig` and verify input object in S3/MinIO.
   - Detect MIME type and compute `blake3` content + config cache key.
   - Check S3 content-addressed cache (`cache/v1/{key}`); short-circuit on cache hit.
   - Plan execution: single document, archive child fan-out, URL crawl fan-out, or PDF page-range fan-out (for large PDFs).
2. **`extract_format` (`xberg-cpu` or `xberg-ocr`)** *(fanned out when applicable)*
   - Run the format extractor against bytes read from S3.
   - Offload `InternalDocument.images` raw bytes to `runs/{wf_id}/{run_id}/images/{idx}`.
   - Persist a lossless compressed **`PipelineSnapshot`** to `runs/{wf_id}/{run_id}/extract.snap.zst`.
3. **`process_embedded_images` (`xberg-ocr`, conditional)**
   - Triggered only if embedded image OCR or captioning is required.
   - Fans out over offloaded image S3 keys in parallel, folds OCR/caption results back into the snapshot.
4. **`postprocess_redact_render` (`xberg-cpu`)**
   - Atomic stage preserving in-memory `ProcessingDocument` redaction witness sealing and surface verification.
   - Runs: surface derivation → Early post-processors → language detection → provisional chunking (if needed) → Middle/Late post-processors + Redaction → token reduction → validators → NFC normalization → output formatting.
   - Writes intermediate `ExtractedDocument` snapshot to S3.
5. **`structured_llm_extract` (`xberg-llm`, conditional)**
   - Runs `liter-llm` schema-driven extraction against plain text from S3.
   - Dedicated rate-limit & exponential backoff retry policy (429/5xx retries never re-run OCR or parsing).
6. **`chunk_embed_finalize` (`xberg-embed` or `xberg-cpu`)**
   - Runs final chunking, embeddings/sparse/late-interaction/reranking, document counts, confidence scoring, and final binary packaging (e.g., DOCX/PDF output format if requested).
   - Writes final `ExtractionResult` to `results/{wf_id}/result.json` (or `.zst`) and populates `cache/v1/{key}` if cacheable.

---

## 3. Data, Serialization & Error Contracts

### 3.1 S3 / MinIO Key Layout
- `inputs/{blake3_hex}` — Content-addressed raw uploaded documents (deduplicated; optional TTL lifecycle).
- `runs/{workflow_id}/{run_id}/extract.snap.zst` — Intermediate `PipelineSnapshot` blobs (safe for S3 lifecycle auto-expiry, e.g., 24h–7d).
- `runs/{workflow_id}/{run_id}/images/{index}` — Offloaded binary `ExtractedImage.data` blobs.
- `results/{workflow_id}/result.json` — Final persisted `ExtractionResult`.
- `cache/v1/{cache_key}` — Content-addressed extraction cache shared across all workers.

### 3.2 Lossless `PipelineSnapshot` Envelope
`InternalDocument` derives `Serialize`/`Deserialize`, but intentionally skips ~12 internal fields (`#[serde(skip)]`) for the FFI wire format:
- `uris_dropped`, `ocr_text_pages`, `recorded_formulas`, `ocr_coordinate_frame`, `ocr_text_claimed_by_tables`, `ocr_source_spans`
- Rendering flags: `ocr_text_only`, `append_ocr_text`, `escape_markdown`, `include_watermarks`, `page_marker_format`, `table_anchors`

`PipelineSnapshot` (serialized with `rmp-serde` MessagePack + `zstd` into S3) explicitly stores these fields alongside `InternalDocument` and image S3 references so zero fidelity is lost across Activity boundaries.

### 3.3 Error Classification & Retry Policy
Map `XbergError` variants cleanly to Temporal `ApplicationError`:
- **Non-Retryable (fail fast):** `Validation`, `UnsupportedFormat`, `Parsing` (corrupt input), `SecurityLimitExceeded`, `MissingDependency`, `Plugin` configuration errors.
- **Retryable (backoff + retry):** `Io`, S3/MinIO transient errors, HTTP/URL fetch 5xx/timeouts, `liter-llm` 429/5xx/network errors, transient OCR/runtime failures, and worker crashes/OOMs (detected via Activity Heartbeat timeout).
- **Heartbeats & Cancellation:** Activities emit periodic Temporal heartbeats (wired to `ProgressSink` / per-page progress) and forward Temporal cancellation signals into `ExtractionConfig::cancel_token`.

### 3.4 Configuration & Credentials (Env-Only, Never Committed)
```env
# Temporal
TEMPORAL_ADDRESS=http://localhost:7233
TEMPORAL_NAMESPACE=default
TEMPORAL_TLS_ENABLED=false
TEMPORAL_API_KEY=

# S3 / MinIO
S3_ENDPOINT=http://localhost:9000
S3_BUCKET=xberg
S3_REGION=us-east-1
S3_ACCESS_KEY_ID=
S3_SECRET_ACCESS_KEY=
S3_ALLOW_HTTP=true
S3_PREFIX=
```

---

## 4. Phased Implementation Roadmap

### Phase 1: Workspace Strip & Clean Rust-Only Baseline
- [x] Remove polyglot crates & packages (`crates/xberg-{py,node,php,wasm,ffi,jni}`, `packages/`, `cli-proxy/`, non-Rust `e2e/`, `alef.toml`, `Package.swift`, `composer.json`, `pyproject.toml`, `package.json`, `pnpm-workspace.yaml`, `go.work`, etc.).
- [x] Update root `Cargo.toml` workspace members and align `rust-toolchain.toml` to `stable` (rustc 1.99.1).
- [x] Verify clean baseline build & Rust unit tests (`cargo check -p xberg`).

### Phase 2: Object Storage Layer & Pure Pipeline Stages
- [x] Create `crates/xberg-temporal` and add workspace deps (`temporalio-sdk` 1.3, `temporalio-client` 1.3, `temporalio-macros` 1.3, `temporalio-common` 1.3, `temporalio-workflow` 1.3, `object_store` 0.14, `rmp-serde`, `zstd`).
- [x] Implement `BlobStore` abstraction (`ObjectStoreBlobStore` for S3/MinIO + `InMemory` for unit tests) and S3-backed `S3CacheBackend`.
- [x] Implement lossless `InternalDocumentSnapshot` + `PipelineSnapshot` (preserving all `#[serde(skip)]` fields + offloading embedded image bytes to S3).
- [x] Refactor `crates/xberg/src/core/extractor/` and `crates/xberg/src/core/pipeline/stages.rs` into the 6 pure, stateless stage functions.
- [x] Add end-to-end unit tests running all stages through `InMemory` BlobStore (including S3 cache hit verification).

### Phase 3: Temporal Workflows, Activities & Worker Runtime
- [x] Implement `DocumentExtractionWorkflow` and `BatchExtractionWorkflow` (with bounded-concurrency child-workflow fan-out/fan-in).
- [x] Implement Temporal Queries (`get_progress`) and Cancellation propagation into `CancellationToken`.
- [x] Implement the 6 Temporal Activities (`xberg.ingest_and_plan`, `xberg.extract_format`, `xberg.process_embedded_images`, `xberg.postprocess_redact_render`, `xberg.structured_llm_extract`, `xberg.chunk_embed_finalize`) with `XbergError` retryable/non-retryable mapping and automatic heartbeats.
- [x] Add `xberg worker` CLI command supporting queue selection (`--queues all` or `--queues cpu,ocr,llm,embed`) and graceful Ctrl-C drain.
- [x] Add `.env.example` (with `.env` verified gitignored and zero-`unsafe` `.env` parsing in `RuntimeConfig::from_env()`).

### Phase 4: Rewire Entrypoints (REST API, CLI, MCP)
- [x] Add `PipelineExecutor` seam in `crates/xberg/src/engine/seams/executor.rs` and implement it for `XbergTemporalClient`.
- [x] **REST API (`crates/xberg/src/api/`):** Rewire `/extract`, `/extract-async`, `/jobs/{id}`, `DELETE /jobs/{id}`, `/process`, `/v1/convert/file` through Temporal + S3/MinIO, allow `s3://` URIs alongside raw uploads, and add `POST /extract-s3`.
- [x] **CLI (`crates/xberg-cli/`):** Wire `xberg extract` (with `--async`), `xberg batch`, `xberg serve`, `xberg mcp`, `xberg worker`, and `xberg job status|cancel` through Temporal + S3/MinIO (staging local/stdin files automatically and accepting `s3://` URIs).
- [x] **MCP Server (`crates/xberg/src/mcp/server.rs`):** Route MCP extraction tools through the Temporal `PipelineExecutor` and allow `s3://` URIs on both stdio and HTTP transports.
- [x] Add ignored live E2E test suite (`crates/xberg-temporal/tests/live_temporal_e2e.rs`).

### Phase 5: Full-Pipeline Migration, Full-Feature Build (`--features all`) & Live Verification
- [x] **Credential Handoff & Provisioning:** Verified `.env` (`TEMPORAL_ADDRESS=http://100.88.152.92:7233`, `S3_ENDPOINT=http://100.88.152.92:9000`) and created MinIO bucket `xberg` (HTTP 200).
- [x] **All Remaining Local Pipelines Migrated to Temporal (Zero Production Local Fallbacks):**
  - `UrlIngestionWorkflow` (`xberg.fetch_url` + child `DocumentExtractionWorkflow` fan-out + `xberg.merge_url_results`) for `http://`/`https://` crawling via `crawlberg`.
  - Recursive archive fan-out (`zip`, `tar`, `7z`, `gz`) via `xberg.unpack_archive` -> child `DocumentExtractionWorkflow`s (with decremented `max_archive_depth`) -> `xberg.merge_archive_children`.
  - Standalone `ChunkTextWorkflow` (`xberg.chunk_text`, `xberg chunk`) and `EmbedTextWorkflow` (`xberg.embed_texts` on `xberg-embed`, `xberg embed`).
  - S3/MinIO cache stats & clear (`GET /cache/stats`, `DELETE /cache/clear`, `xberg cache stats|clear`) via `BlobStore::list_prefix` / `delete_prefix`.
  - Layout-page selection (`extract_with_layout_pages`) routed through `DocumentExtractionWorkflow`.
  - Removed all non-test local execution fallbacks in `Engine` (`extract`, `extract_batch`, `extract_batch_with_input_options`, `extract_with_layout_pages`), `ExtractionService`, and REST handlers (async jobs & cache endpoints).
- [x] **Full-Feature (`--features all`) Build Verified with Zero Warnings:** Native PDF + PDFium surface, Tesseract OCR, PaddleOCR, Sceptre OCR, Candle VLM OCR, Layout Detection, ONNX Embeddings, Reranking, `liter-llm`, Classification, Captioning, GLiNER NER, Summarization, Audio Transcription, Tree-Sitter, HEIC, Archives, URL Crawling, Redaction, REST API, MCP, and MCP-HTTP.
- [x] **Live End-to-End Verification Against External Temporal + MinIO (11/11 Checks Passed):**
  - `live_temporal_e2e`: raw upload + `s3://` URI + S3 cache hit + `BatchExtractionWorkflow` (**2/2 passed**)
  - Full-feature suite (`--features all`): Native PDF, Tesseract Image OCR on `xberg-ocr`, Tree-Sitter Rust code extraction, heterogeneous 4-document `BatchExtractionWorkflow` (PDF + PNG OCR + Rust + Markdown), and `EmbedTextWorkflow` on `xberg-embed` (384-dim vectors) (**5/5 passed**)
  - Multi-pipeline suite: Recursive nested ZIP archive fan-out (`sub/inner.zip` -> `nested.json`), HTML + Stage 4 PII redaction, `UrlIngestionWorkflow` (`https://example.com`), `ChunkTextWorkflow` (`xberg chunk`), S3/MinIO cache stats/clear (REST + CLI), and live MCP HTTP server (**6/6 passed**)
- [x] **Dockerfiles, Docker Compose & Helm Chart Updated:**
  - Removed 6 obsolete polyglot Dockerfiles (`manylinux-node`, `manylinux-rustler`, `musl-ffi`, `musl-node`, `musl-python`, `musl-rustler`) and updated all 5 remaining Dockerfiles (`Dockerfile.full`, `Dockerfile.core`, `Dockerfile.cli`, `Dockerfile.binstall-musl`, `Dockerfile.musl-build`) to copy `crates/xberg-temporal/`.
  - Added `docker/docker-compose.temporal.yml` for separate `api`, `mcp`, `worker-cpu`, `worker-ocr`, `worker-llm`, and `worker-embed` containers against external Temporal + MinIO.
  - Updated `charts/xberg` (`values.yaml`, `values.schema.json`, `_helpers.tpl`, `deployment.yaml`, `service.yaml`, `pdb.yaml`, plus new `mcp-deployment.yaml`, `mcp-service.yaml`, `worker-deployments.yaml`, `worker-hpa.yaml`) for Temporal/S3 env wiring, standalone MCP HTTP, and independently scalable per-queue worker Deployments & HPAs.

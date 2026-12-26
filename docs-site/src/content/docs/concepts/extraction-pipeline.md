---
title: "Extraction Pipeline"
---

Every file Xberg processes follows the same multi-stage pipeline. A PDF, a scanned
image, a spreadsheet, an email attachment: they all enter at the top and come out as a
structured `ExtractedDocument` inside an `ExtractionResult` envelope. The stages run in a fixed order, but several
of them are conditional. Caching can short-circuit the entire flow. OCR only runs when
images are present. Post-processing steps only fire if you've configured them.

This page walks through each stage in detail so you understand what happens to your file, when, and why.

---

## How the Pipeline Works

```mermaid
flowchart TD
    Input(["Input: URI or raw bytes"]):::input

    Input --> S1["<b>1. Cache Lookup</b>\nHash file + config, check for stored result"]
    S1 -->|Cache hit| FastReturn(["Return cached ExtractedDocument"]):::cached

    S1 -->|Cache miss| S2["<b>2. MIME Detection</b>\nResolve file type from extension or explicit param"]
    S2 --> S3["<b>3. Registry Lookup</b>\nFind the right DocumentExtractor for this MIME type"]
    S3 --> S4["<b>4. Format Extraction</b>\nRun the extractor: PDF, Excel, image, email, etc."]

    S4 --> S5{"<b>5. OCR</b>\nImages present\nand OCR enabled?"}
    S5 -->|Yes| OCR["Run OCR backend\n(Tesseract / PaddleOCR / Sceptre / VLM)"]
    S5 -->|No| S6

    OCR --> S6["<b>6. Post-Processors</b>\nEarly (quality score) → Middle → Late"]
    S6 --> S7["<b>7. Token Reduction + Validators</b>\nCheck result meets requirements"]
    S7 --> S8["<b>8. Structured Extraction + Chunking</b>\nLLM extraction, output format, chunks"]

    S8 --> S9["<b>9. Cache Store</b>\nSave result for future lookups"]
    S9 --> Output(["Return ExtractionResult envelope"]):::output

    classDef input fill:#e3f2fd,stroke:#1565c0,color:#0d47a1
    classDef output fill:#e8f5e9,stroke:#2e7d32,color:#1b5e20
    classDef cached fill:#fff8e1,stroke:#f9a825,color:#e65100
```

The diagram above shows every stage in sequence. Let's break each one down.

---

## 1. Cache Lookup

When caching is enabled (`use_cache=True` in your `ExtractionConfig`; it is off by default), the pipeline starts by
computing a hash from the file's content and your configuration. If a result with that
exact hash already exists in the cache, it's returned immediately. No extraction, no OCR,
no post-processing. The entire pipeline is skipped.

This is significant for workloads that reprocess the same files. Repeated extractions of
the same document go from hundreds of milliseconds to single-digit milliseconds.

Cache keys are content-based, not path-based. If you rename a file but the bytes are
identical, the cache still hits. If you change your config (switch OCR backends, adjust
chunking), a new cache key is generated so stale results are never returned.

---

## 2. MIME Detection

Before Xberg can extract anything, it needs to know what format the file is. It resolves
the MIME type through one of two paths:

- **Explicit:** You pass `mime_type="application/pdf"` and Xberg validates it against the list of supported types.
- **Auto-detection:** Xberg reads the file extension (for example, `.pdf` →
  `application/pdf`) from an internal mapping table.

If the resolved MIME type isn't in the supported list, the pipeline stops immediately with
an `UnsupportedFormat` error. No compute is wasted on files Xberg can't handle.

For the full details on how extension mapping, normalization, and validation work, see [Format Support](/reference/formats/).

---

## 3. Registry Lookup

With the MIME type resolved, Xberg queries the extractor registry to find the
`DocumentExtractor` that handles this format. The registry is a map from MIME types to
extractor implementations, managed by the [plugin system](/concepts/plugin-system/).

If multiple extractors are registered for the same MIME type (for example, you registered a
custom PDF extractor alongside the built-in one), the one with the higher `priority()` value
is selected. Built-in extractors default to a priority of 50 (0-25 is reserved for
fallback/low-quality extractors, 51-100 for premium or specialized ones), so a custom
extractor needs a priority above 50 to take precedence over the built-in default.

```rust title="registry_lookup.rs"
let registry = get_document_extractor_registry();
let extractor = registry.get("application/pdf")?;
```

---

## 4. Format Extraction

This is the core of the pipeline. The selected extractor reads the file and produces an
`ExtractedDocument` containing the extracted text, metadata (author, title, creation date),
page count, and detected language.

Each file format has a tailored extraction strategy:

| Format                             | What happens                                                                                                                                                                                                                                                                                                                                                             |
| ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **PDF**                            | Text is extracted directly from the PDF text layer using xberg's native PDF engine (pure Rust). If the PDF contains embedded images (scanned pages, diagrams), those images are collected and passed to the OCR stage. A page whose glyph mapping resolves to the wrong-but-real letters (so the text reads as no genuine language) is also routed to OCR automatically. |
| **Excel / Spreadsheets**           | Each sheet is parsed individually using calamine. Cell values are assembled into structured Markdown tables, preserving column alignment.                                                                                                                                                                                                                                |
| **Images** (JPEG, PNG, TIFF, etc.) | The image bytes are loaded into memory and forwarded directly to the OCR backend. There is no text layer to extract from an image.                                                                                                                                                                                                                                       |
| **XML / Plain text**               | A streaming parser processes the file incrementally. This keeps memory usage constant even for multi-gigabyte files because the entire file is never loaded at once.                                                                                                                                                                                                     |
| **Email** (`.eml`, `.msg`)         | The MIME structure is parsed. The email body (plain text or HTML) is extracted as the main content. Attachments are extracted recursively using the same pipeline.                                                                                                                                                                                                       |
| **Office** (DOCX, PPTX)            | The file is a ZIP archive containing XML. Xberg opens the archive, locates the content XML parts, and parses the document structure into text.                                                                                                                                                                                                                           |

The extracted document at this point contains raw extracted text. It hasn't been validated, scored, or chunked yet.

---

## 5. OCR (Conditional)

OCR runs only when two conditions are true: the file contains images (or is an image itself), and OCR is enabled in the configuration. Even when both conditions are met, Xberg applies a third check: if the format extractor already produced text, OCR is skipped. This avoids redundant processing on PDFs that have a searchable text layer.

You can override this behavior with `ocr_mode="force"`, which tells Xberg to always run
OCR regardless of whether text was already extracted. This is useful for PDFs where the text
layer is unreliable or incomplete.

Conversely, `ocr_mode="disabled"` skips OCR entirely. Image files that would normally require
OCR return empty content instead of raising a `MissingDependencyError`. This is useful when
you want to extract text from non-image formats only and avoid OCR overhead or dependency
requirements.

```mermaid
flowchart LR
    A{"Images present?"} -->|No| Skip(["Skip OCR"])

    A -->|Yes| B{"ocr_mode force?"}
    B -->|Yes| Run["Run OCR backend"]
    B -->|No| C{"Text already\nextracted?"}
    C -->|Yes| Skip
    C -->|No| Run

    Run --> Merge["Merge OCR output\nwith extracted text"]

    style Skip fill:#f5f5f5,stroke:#bdbdbd
    style Run fill:#e8f5e9,stroke:#2e7d32
```

Xberg ships multiple OCR backends:

| Backend       | Engine               | When to use it                                                                           |
| ------------- | -------------------- | ---------------------------------------------------------------------------------------- |
| **Tesseract** | Native Rust bindings | Default. Fast, solid accuracy for Latin scripts. Good general-purpose choice.            |
| **PaddleOCR** | ONNX Runtime         | Best accuracy for Chinese, Japanese, Korean (CJK) scripts. Runs natively without Python. |
| **Sceptre**   | ORT or tract         | EasyOCR Gen2 CRAFT and CRNN pipeline with structured line geometry and confidence.       |
| **VLM OCR**   | liter-llm providers  | Best for handwriting, poor scans, and complex layouts. Requires a vision-capable model.  |

When OCR completes, the OCR output is merged with any text the format extractor already
produced. The merged result moves to post-processing.

---

## 6. Post-Processors

Post-processors are the first step after extraction and OCR. They receive the `ExtractedDocument` and can modify it in any way: clean up text, extract entities, redact sensitive content, reformat output, or add custom metadata.

Post-processors run in three ordered stages so you can control what happens first. Language detection runs between the
Early and Middle stages:

| Stage      | Purpose                | Examples                                                                                  |
| ---------- | ---------------------- | ----------------------------------------------------------------------------------------- |
| **Early**  | First look at the text | Built-in quality score (the text is unchanged); custom cleanup processors                 |
| **Middle** | Content analysis       | NER, summarisation, translation, page classification, image captioning, QR-code detection |
| **Late**   | Final transformations  | Output formatting, [redaction & anonymisation](/guides/redaction/)                        |

The seven OSS v5 enrichment processors all register through the shared `register_builtin()` umbrella (`crates/xberg/src/plugins/processor/builtin/mod.rs`) behind their feature gates: `ner`, `redaction`, `summarization`, `translation`, `classification`, `captioning`, `qr-codes`. Each is feature-gated and registered only when its Cargo feature is active.

LLM stages bound what they send and check what they receive. `page_classification.max_pages` and
`captioning.max_images` limit the calls per document (both unlimited by default), and translation splits
text longer than `translation.max_segment_chars` (16000 characters) at paragraph, line or word
boundaries. An answer cut off at the provider's token limit fails translation, classification, entity
recognition and structured extraction; abstractive summarisation and VLM OCR keep the partial text and
add a processing warning. Usage of calls completed before a failure stays in `llm_usage`.

Each post-processor declares what its errors mean. By default an error is recorded in
`processing_warnings` and the pipeline continues, so a buggy post-processor can't take down
your extraction pipeline. A processor that declares `FailurePolicy::Fatal`, such as built-in
redaction, fails the extraction instead.

Redaction runs Late by design: it must see the populated `entities`, `summary`,
`translation`, and `page_classifications` fields so it can rewrite their textual content
before the result leaves Xberg. The original pre-redaction text is dropped at the end
of the pipeline; only `ExtractedDocument.redaction_report` carries byte offsets back into
the original.

**Quality scoring** is an optional Early-stage post-processor. When `enable_quality_processing=True`, Xberg analyzes the retained text and assigns a
cleanliness/readability score between 0.0 and 1.0. The score penalizes OCR artifacts, embedded script/style noise, and
navigation chrome; it rewards sentence and paragraph structure, multiple paragraphs, and punctuation, with an
optional metadata bonus. It is not a completeness or recall score: clean text can score highly even when other content
was omitted. When OCR ran and recognized at least 20 words, the score is additionally capped at the recognition
confidence OCR itself reported for that text, so a page OCR had little confidence in cannot score as clean purely
because the characters happened to be well formed. The result is stored in `result.quality_score`; inspect
`result.processing_warnings` separately for known degraded or partial extraction.

---

## 7. Token Reduction + Validators

When `token_reduction` is configured, it shrinks the text after all post-processors have run.

Validators run next. They inspect the `ExtractedDocument` and decide whether it meets your requirements. If a validator
rejects the result, the pipeline stops and the error is returned to the caller.

A validator sees the processed document, not the extractor's output: the text can already be redacted, translated or
token-reduced. Middle and Late post-processors have already run, including any calls they made to a hosted LLM, so
rejecting a result does not prevent those calls. Structured extraction and final chunking have not run yet.

This is intentionally strict. Validators exist to catch results that are fundamentally wrong
(empty text, garbled output, suspiciously short content) before downstream systems consume
them.

```python title="example_validator.py"
class MinLengthValidator:
    def validate(self, result, config):
        if len(result.content) < 100:
            raise ValidationError("Extracted text too short")
```

You register validators through the plugin system. See [Plugin System](/concepts/plugin-system/) for details.

---

## 8. Structured Extraction + Chunking

These steps run after validation. Structured extraction with an LLM runs first, then the output format is applied, and
chunking runs last so that it sees the final text.

**Chunking** is also optional. When you provide a `ChunkingConfig`, the extracted text is split into overlapping fragments with configurable maximum size and overlap. Each chunk records its start and end byte offsets in the text.

```python title="chunking_config.py"
config = ExtractionConfig(
    chunking=ChunkingConfig(max_size=1000, overlap=100)
)
# result.chunks → list of Chunk objects with .content, .metadata.byte_start, .metadata.byte_end
```

Chunking is designed for RAG (Retrieval-Augmented Generation) pipelines. The overlap ensures that context at chunk boundaries isn't lost when chunks are embedded and retrieved independently.

A Middle or Late post-processor that reads chunks gets a provisional set, built before the Middle stage. The final
chunking step replaces it.

---

## 9. Cache Store + Return

If caching is enabled and the extraction completed without errors, the result is written to the cache for future lookups.

Each final `ExtractedDocument` returned in `ExtractionResult.results` contains:

- **`content`** - the fully processed text
- **`metadata`** — format-specific metadata (author, title, creation date, page count, etc.)
- **`chunks`** — optional list of text chunks with offsets (if chunking was configured)
- **`quality_score`** — optional quality assessment (if quality processing was enabled)
- **`processing_warnings`** — stages that failed or returned a partial result

---

## Error Handling Strategy

The pipeline follows a deliberate error strategy: fail early for things the developer can
fix, be resilient for things that are beyond their control.

| Stage             | Error type                                                | What happens                                                          |
| ----------------- | --------------------------------------------------------- | --------------------------------------------------------------------- |
| MIME detection    | `UnsupportedFormat`                                       | Pipeline stops. The file type isn't supported.                        |
| Format extraction | `ParsingError`                                            | Pipeline stops. The file is corrupt or the format couldn't be parsed. |
| Post-processors   | Error under `FailurePolicy::Warn` (default)               | Recorded in `processing_warnings`. Pipeline continues.                |
| Post-processors   | Error under `FailurePolicy::Fatal` (built-in redaction)   | Pipeline stops. The extraction fails with that error.                 |
| Validators        | `ValidationError`                                         | Pipeline stops. The result didn't meet your defined requirements.     |
| System            | I/O failure, out-of-memory, or other system-level failure | Always propagated. These indicate infrastructure problems.            |

For the complete error taxonomy, see [Error Handling](/reference/errors/).

---

## Built-in Optimizations

The pipeline includes several optimizations that run automatically without configuration:

- **Cache short-circuits** bypass every processing stage when a cached result exists
- **Lazy OCR** avoids redundant OCR when the format extractor already produced usable text
- **Streaming parsers** process XML, text, and archive files incrementally with constant memory
- **Parallel batching** with `extract_batch` distributes files across all CPU cores via Tokio
- **Shared async runtime** reuses a single Tokio runtime across calls, avoiding repeated initialization

---

## What to Read Next

- [Architecture](/concepts/architecture/) — how the system is designed
- [Plugin System](/concepts/plugin-system/) — building custom extractors, OCR backends, and processors
- [Format Support](/reference/formats/) — how file types are identified
- [Configuration Guide](/guides/configuration/) — tuning the pipeline
- [OCR Guide](/guides/ocr/) — configuring OCR backends

---
title: "Migrating from Unstructured to Xberg"
---

This guide helps you migrate from Unstructured.io to Xberg for document intelligence workloads.

## Quick Start

**Unstructured API**:

```bash
curl -X POST "https://api.unstructured.io/general/v0/general" \
  -F 'files=@document.pdf'
```

**Xberg API**:

```bash
curl -X POST "http://localhost:8000/v2/extract" \
  -F 'files=@document.pdf' \
  -F 'config={"result_format":"element_based"}'
```

## Output Format Comparison

### Unified Output (Default)

Xberg's default output provides richer metadata than Unstructured:

**Xberg Unified**:

```json
{
  "content": "Full document text...",
  "mime_type": "application/pdf",
  "metadata": {
    "title": "Document Title",
    "authors": ["Author Name"],
    "created_at": "2024-01-15T10:30:00Z",
    "format": {
      "format_type": "pdf",
      "page_count": 10,
      "version": "1.7"
    }
  },
  "tables": [...],
  "images": [...]
}
```

`metadata.format.page_count` is the document's page count for PDF input; other formats, such as HTML, do not provide it. The per-page `pages` array is opt-in: set `pages.extract_pages` (`PageConfig(extract_pages=True)` in Python), as in the examples below. Xberg also turns it on for you when `result_format=element_based` or chunking is enabled.

### Element-Based Output

**Xberg** (when `result_format=element_based`):

```json
{
  "elements": [
    {
      "element_id": "elem-a3f2b1c4",
      "element_type": "title",
      "text": "Introduction",
      "metadata": {
        "page_number": 1,
        "filename": "Document Title",
        "coordinates": {
          "x0": 72.0,
          "y0": 100.0,
          "x1": 540.0,
          "y1": 130.0
        },
        "element_index": 0,
        "additional": {
          "level": "h1",
          "font_size": "24.0"
        }
      }
    },
    {
      "element_type": "narrative_text",
      "text": "This is a paragraph...",
      "metadata": {
        "page_number": 1
      }
    }
  ]
}
```

**Unstructured**:

```json
[
  {
    "type": "Title",
    "text": "Introduction",
    "metadata": {
      "page_number": 1,
      "filename": "document.pdf"
    }
  },
  {
    "type": "NarrativeText",
    "text": "This is a paragraph...",
    "metadata": {
      "page_number": 1
    }
  }
]
```

## API Endpoint Mapping

| Unstructured               | Xberg          | Notes                             |
| -------------------------- | ------------------ | --------------------------------- |
| `POST /general/v0/general` | `POST /v2/extract`    | Single/batch extraction           |
| N/A                        | `GET /health`      | Health check                      |
| N/A                        | `GET /admin/cache/stats` | Cache statistics                  |

## Element Type Mapping

| Unstructured    | Xberg        | Notes                               |
| --------------- | ---------------- | ----------------------------------- |
| `Title`         | `title`          | PDF hierarchy (h1-h6) detection     |
| `NarrativeText` | `narrative_text` | Paragraphs split on double newlines |
| `ListItem`      | `list_item`      | Bullets, numbered, lettered         |
| `Table`         | `table`          | Tab-separated text representation   |
| `Image`         | `image`          | Format, dimensions in metadata      |
| `PageBreak`     | `page_break`     | Between pages in multi-page docs    |
| `Header`        | `header`         | Page header text                    |
| `Footer`        | `footer`         | Page footer text                    |
| N/A             | `heading`        | Section headings (beyond title)     |
| N/A             | `code_block`     | Code snippets                       |
| N/A             | `block_quote`    | Quoted text blocks                  |

## Code Examples

### Python

**Unstructured**:

```python
from unstructured.partition.auto import partition

elements = partition(filename="document.pdf")
for element in elements:
    print(f"{element.category}: {element.text}")
```

**Xberg**:

```python
import asyncio

from xberg import ExtractInput, ExtractionConfig, PageConfig, extract


async def main(pdf_bytes: bytes) -> None:
    # Option 1: Element-based output
    config = ExtractionConfig(result_format="element_based")
    output = await extract(
        ExtractInput(kind="bytes", bytes=pdf_bytes, mime_type="application/pdf"), config
    )
    result = output.results[0]

    for element in result.elements:
        print(f"{element.element_type}: {element.text}")
        if element.metadata.page_number:
            print(f"  Page: {element.metadata.page_number}")

    # Option 2: Unified output with per-page content (pages are opt-in)
    config = ExtractionConfig(pages=PageConfig(extract_pages=True))
    output = await extract(
        ExtractInput(kind="bytes", bytes=pdf_bytes, mime_type="application/pdf"), config
    )
    result = output.results[0]
    print(result.content)  # Full text
    print(result.metadata.title)  # Document metadata
    for page in result.pages:
        print(f"Page {page.page_number}: {page.content[:100]}")


asyncio.run(main(pdf_bytes))
```

### TypeScript

**Unstructured** (via API):

```typescript
const formData = new FormData();
formData.append("files", fileBlob);

const response = await fetch("https://api.unstructured.io/general/v0/general", {
  method: "POST",
  body: formData,
});
const elements = await response.json();
```

**Xberg**:

```typescript
import { ExtractInputKind, extract } from "@xberg-io/xberg";

// Option 1: Element-based output
const elementOutput = await extract(
  {
    kind: ExtractInputKind.Bytes,
    bytes: pdfBuffer,
    mimeType: "application/pdf",
    filename: "document.pdf",
  },
  { resultFormat: "element_based" },
);
const elementResult = elementOutput.results[0];

for (const element of elementResult.elements) {
  console.log(`${element.elementType}: ${element.text}`);
}

// Option 2: Unified output with pages
const pageOutput = await extract(
  {
    kind: ExtractInputKind.Bytes,
    bytes: pdfBuffer,
    mimeType: "application/pdf",
    filename: "document.pdf",
  },
  { pages: { extractPages: true } },
);
const pageResult = pageOutput.results[0];

for (const page of pageResult.pages) {
  console.log(`Page ${page.pageNumber}:`, page.content);
}
```

### CURL

**Unstructured**:

```bash
curl -X POST "https://api.unstructured.io/general/v0/general" \
  -H "unstructured-api-key: $API_KEY" \
  -F 'files=@document.pdf' \
  -F 'strategy=hi_res'
```

**Xberg**:

```bash
# Element-based output
curl -X POST "http://localhost:8000/v2/extract" \
  -F 'files=@document.pdf' \
  -F 'config={"result_format":"element_based"}'

# With configuration JSON
curl -X POST "http://localhost:8000/v2/extract" \
  -F 'files=@document.pdf' \
  -F 'config={"result_format":"element_based","pages":{"extract_pages":true}}'
```

## Feature Comparison

### What Xberg Adds

1. **Richer Metadata**: Format-specific discriminated unions (PDF, Excel, Email, etc.)
2. **Native Per-Page**: `PageContent` with byte offsets, hierarchy, tables, images per page
3. **134 Formats**: vs Unstructured's ~30 formats
4. **Performance**: Rust-based native implementation (vs Python-based)
5. **15 Language Bindings**: Rust, Python, TypeScript/Node, Ruby, PHP, Go, Java, C#, Elixir, Dart, Kotlin Android, Swift, Zig, WASM, C FFI
6. **Built-in Embeddings**: ONNX models via `chunking.embedding` on `/v2/extract` or the `xberg embed` command (no external API). The REST API has no embedding route
7. **Smart Hierarchy**: PDF font-size clustering for h1-h6 detection
8. **Bounding Boxes**: Preserved from PDF source in element coordinates

### What Unstructured Has

1. **Layout Detection Models**: ML-based layout analysis (GPU-accelerated)
2. **Cloud API**: Hosted service (Xberg requires self-hosting)
3. **More Element Types**: More granular element classification
4. **Mature Ecosystem**: Larger community, more integrations

## Configuration Mapping

| Unstructured Parameter                | Xberg Config                     | Notes                              |
| ------------------------------------- | ------------------------------------ | ---------------------------------- |
| `strategy=hi_res`                     | `pdf_options.hierarchy.enabled=true` | PDF hierarchy extraction           |
| `coordinates=true`                    | Always included when available       | Bounding boxes in element metadata |
| `languages=["eng"]`                   | `ocr.language="eng"`                 | OCR language                       |
| `extract_image_block_types=["image"]` | `images.extract_images=true`         | Image extraction                   |
| `chunking_strategy="by_title"`        | `chunking.max_size=1000`            | Text chunking (basic)              |
| `embedding_model="..."`               | `chunking.embedding.model="..."`     | Embedding generation               |

## Migration Checklist

- [ ] Update API endpoint URLs (Unstructured → Xberg)
- [ ] Add `result_format=element_based` (in the `config` JSON) if using element-based workflow
- [ ] Update element type references (`Title` → `title`, camelCase → snake_case)
- [ ] Update metadata field references (Xberg has richer metadata structure)
- [ ] Test with sample documents to verify output equivalence
- [ ] Update error handling (Xberg uses HTTP 422 for validation errors)
- [ ] Configure caching if needed (Xberg has built-in file-based cache)
- [ ] Set up embeddings if using RAG pipeline (Xberg has built-in ONNX support)

## Advanced: Hybrid Approach

You can use **both formats** simultaneously:

```python
import asyncio

from xberg import ExtractInput, ExtractionConfig, PageConfig, extract


async def main(pdf_bytes: bytes) -> None:
    config = ExtractionConfig(
        result_format="element_based",  # Get elements
        pages=PageConfig(extract_pages=True),  # Also get per-page content
    )
    output = await extract(
        ExtractInput(kind="bytes", bytes=pdf_bytes, mime_type="application/pdf"), config
    )
    result = output.results[0]

    # Element-based processing
    for element in result.elements:
        if element.element_type == "title":
            index_heading(element.text)

    # Page-based processing
    for page in result.pages:
        if page.hierarchy:
            for block in page.hierarchy.blocks:
                if block.level == "h1":
                    process_section(block.text)


asyncio.run(main(pdf_bytes))
```

## Performance Tips

1. **Enable Caching**: set `use_cache: true` (default `false`) for repeated extractions
2. **Disable OCR**: For native text only (no OCR fallback, even on images), set `ocr_mode: {"mode": "disabled"}`. Searchable PDFs already skip OCR by default (`{"mode": "auto"}`)
3. **Limit Page Extraction**: Only enable `pages` if you need per-page content
4. **Batch Processing**: Send multiple files in single request (up to 100 MB total by default, set by `max_request_body_bytes`)
5. **Use Embeddings Wisely**: Enable only for chunked content destined for vector DB

## Getting Help

- **Documentation**: [Xberg on GitHub](https://github.com/xberg-io/xberg)
- **Issues**: [Xberg issue tracker](https://github.com/xberg-io/xberg/issues)
- **API Reference**: See `docs/api/` for endpoint documentation

## Next Steps

After migration:

1. Explore Xberg-specific features (hierarchy, per-page metadata, embeddings)
2. Optimize your pipeline with native Rust performance

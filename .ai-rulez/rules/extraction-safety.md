---
type: Decision
title: Extraction Safety
description: "Xberg extraction safety: SecurityLimits, MIME validation, fallback eligibility, partial results, error text. Use when editing extractors or core."
paths:
  - "crates/xberg/src/extractors/**"
  - "crates/xberg/src/extraction/**"
  - "crates/xberg/src/core/**"
  - "crates/xberg/src/enrich.rs"
  - "crates/xberg/src/error.rs"
x-ai-rulez:
  kind: rule
  id: extraction-safety
  metadata:
    priority: critical
---

- Always use `SecurityLimits` to cap archive size, compression ratio, file count, and nesting depth for user content. Use `ZipBombValidator` for archive extraction.
- `SecurityLimits` also carries `max_entity_length`, `max_content_size`, `max_xml_depth`, `max_table_cells`, `max_pages`, and `max_html_elements` (`extractors/security.rs`). `max_html_elements` is checked by `extraction::html::enforce_html_element_cap` (or the cumulative `HtmlElementCap`) before HTML is parsed: the HTML extractor fails, EPUB charges each spine member as it is read (`epub/content.rs`) and fails, and EML/MSG bodies over the cap skip conversion and `build_document_structure` (`extraction/email/mod.rs`, `extractors/email.rs`). `max_pages` defaults to `None` and is the only guard on per-page OCR/layout work — byte limits do not bound page count.
- Validate MIME type before extraction — never trust file extensions alone (`core/mime.rs::validate_mime_type`)
- The extractor chain falls back ONLY for fallback-eligible failures: `is_extractor_fallback_eligible` (`core/extractor/file.rs`) matches `UnsupportedFormat` and `Plugin` and nothing else. A `Parsing`, `Io`, `Ocr`, or `Validation` error aborts the chain by design — do not look for a second extractor's attempt when debugging one. A successful fallback records an `"extractor-fallback"` `ProcessingWarning` naming the extractor that ran.
- Preserve partial results on failure — return what was extracted with error context. Applied unevenly: honoured in the HWP and PPTX container paths, explicitly not in `enrich.rs` (which drops the partial result on any error).
- Errors carry a message and an optional `#[source]` chain — that is all. `XbergError` has no `suggestion` field; put the remedy in the message text.
- Never expose internal file paths or system details in error messages returned to users

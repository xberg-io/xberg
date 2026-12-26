---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Bound the optional OCR reads of each page and the pages held for OCR

## Context and Problem Statement

A page is read once by OCR and may then be read again by retries: source strips, row rereads, region probes,
turned and re-segmented reads, and reads of its embedded images. Each retry family had its own cap or none, so
nothing bounded their sum. Each extraction also sized its batches against the same free memory, so concurrent
extractions each held a full batch. What bounds the OCR work of one document and of one process?

## Decision Drivers

* The text of a page's first read is never lost to a limit.
* The same input gives the same output however concurrent pages are scheduled.
* No new public configuration.

## Considered Options

* A public field in `SecurityLimits`
* One internal pool of optional reads per document
* An internal allowance of optional reads per page

## Decision Outcome

Chosen option: "An internal allowance of optional reads per page", because a shared pool would give the last
reads to whichever pages finished first, and a public field would add an option to every binding.

Each page may make 48 optional backend reads: room for 16 source strips and 4 rereads, the region probes and
the single retries. A first read is never counted or refused. A refused retry keeps the read it would have
improved, and a document that had any retry refused carries one `ocr` warning. The extractor of a PDF or image
installs the budget in `ExtractionRuntime`, and each page's `OcrConfig` carries its allowance.

A read of a page's embedded images is counted only when the page itself was already read from a drawn raster.
When the raster is blank or missing, those images are the page's only text source and are its first read.

The following reads are not counted either:

* reads of embedded pictures and the numeric and noise-paint proof reads, each of which has its own fixed cap;
* the sparse-glyph trial and normal rereads, the direct-RGB budget recovery rerun and the strips read after a
  failed JPEG render, each a pass that runs at most once per page;
* the reads of configured fallback stages and the embedded-image recovery after the pipeline, each of which
  runs at most once per page and stage;
* layout-region reads, which run once per detected region.

The proof reads wait for the same recognition permit as every other Tesseract read.

One process-wide pool of page-raster permits, sized from the thread budget, bounds the pages whose rasters OCR
holds. The call that renders a batch takes the permits and holds them until the batch is processed.

### Consequences

* Good, because the OCR work of a document is bounded by its page count.
* Good, because the result does not depend on task scheduling.
* Bad, because a page that needs more than 48 retries keeps weaker text.
* Bad, because a new retry must ask for its page's allowance itself.
* Bad, because concurrent extractions may wait for each other's pages.

### Confirmation

`crates/xberg/src/extractors/pdf/ocr/call_budget_tests.rs` counts backend calls with a lowered allowance and
with the default one. `crates/xberg/src/extractors/pdf/ocr/pipeline/page_ocr/batches/tests/page_permit_tests.rs`
keeps two concurrent extractions within the page permits.

---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Return the document from a failed enrichment

## Context and Problem Statement

`enrich` takes the document by value, so a failing stage lost it, along with the results of earlier stages and the
recorded LLM usage. What does a caller get back?

## Considered Options

* Return `Ok` with processing warnings
* Return an error that owns the partially enriched document

## Decision Outcome

Chosen option: "Return an error that owns the partially enriched document", because callers would read `Ok` as
success.

* `enrich` returns `EnrichError` with the public fields `source`, the failing stage's error, and `extraction`, the
  document as far as it was enriched. The first failing stage ends the run.
* The type is `#[non_exhaustive]`, its `Debug` output leaves the document out, and converting it into `XbergError`
  keeps `source` and drops the document.

### Consequences

* Good, because paid-for results and usage survive a failed stage.
* Good, because the error converts into `XbergError`.
* Good, because logging the error does not log the document text.
* Bad, because the signature of `enrich` breaks.

### Confirmation

* `enrich_failure_keeps_the_document_and_the_earlier_stage_results` in `crates/xberg/tests/enrich.rs`.
* `a_failed_caption_keeps_its_usage` in `crates/xberg/src/enrich.rs`.

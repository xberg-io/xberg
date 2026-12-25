---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Run every extraction through Engine

## Context and Problem Statement

A public tower service called the extractors directly, beside the engine, and each front end assembled its own path.
Path inputs fell back to lower-priority extractors, while bytes inputs ran only the first one. How many extraction
paths are there?

## Considered Options

* Keep the service as a wrapper over `Engine`
* Delete the service and give path and bytes inputs one candidate loop

## Decision Outcome

Chosen option: "Delete the service and give path and bytes inputs one candidate loop", because a second path has to
repeat every rule of the first and drifts from it.

* One loop runs over a source that is a path or bytes. Bytes take every extractor registered for the MIME type,
  because `can_handle` needs a path.
* An explicit layout-page selection names one extractor and has no fallback.
* The rules for remote callers live in `service::remote`, shared by the front ends.

### Consequences

* Good, because a rule added to the engine reaches every front end.
* Good, because lower-priority custom extractors serve as fallbacks for bytes inputs too.
* Bad, because public types are removed, and an embedder that wants tower wraps `Engine::extract` itself.
* Bad, because bytes output can change for a document whose first extractor fails in a way that allows a fallback.

### Confirmation

* `an_inference_failure_on_bytes_falls_back_to_the_next_extractor` and
  `a_non_eligible_error_on_bytes_does_not_cascade` in `crates/xberg/src/core/extractor/file.rs`.
* `rg ExtractionService crates/xberg/src` finds nothing.

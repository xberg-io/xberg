---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Retrieval calls have a time limit that excludes model loading

## Context and Problem Statement

Dense, sparse, late-interaction and rerank calls had a time limit that only some model types honoured: local and
hosted models could run without bound. What does the configured limit cover, given that a first call may also download
and load a large model?

## Considered Options

* The limit covers the wait for an inference slot and the inference, not the model download and load
* The limit covers the whole call, including download and load

## Decision Outcome

Chosen option: "The limit covers the wait for an inference slot and the inference", because counting download and load
would fail every first run with a large model at the default limit.

* `embed_timeout_secs` and `rerank_timeout_secs` apply to every model type in all four families. The default is 60
  seconds and `0` disables the limit. An expired limit returns `XbergError::Timeout`.
* The clock starts once a local model is loaded. A hosted or plugin call is limited as a whole.
* Local inference is checked between batches and after the last one. It cannot be interrupted, so an async caller
  that stops waiting leaves the inference slot with the work that is still running.
* The limit is per call. Extraction embeds chunks one batch window at a time, so there it applies to each window and
  not to the chunk-vector stage as a whole. A plugin dense backend takes all chunks in one call.
* wasm32 has no monotonic clock, so no limit is enforced there.

### Consequences

* Good, because a hung or very slow backend cannot hold a caller indefinitely.
* Bad, because a large standalone call that takes longer than the limit now fails until the limit is raised.
* Bad, because an async call that queues for a slot behind a call still loading its model spends its limit on that
  wait. Releasing the slot during loading would let abandoned calls keep several models resident.

### Confirmation

The tests in `deadline.rs`, the expired-deadline tests of each engine, the static model tests and the hosted deadline
tests in `embeddings/mod.rs`.

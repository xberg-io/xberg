---
status: superseded
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0054"]
superseded-by: "0103"
---

# Keep the OCR backend registry process-wide

## Context and Problem Statement

ADR-0054 says a `PluginSet` owns the OCR registry and that `EngineBuilder` has `with_ocr_backend`. A set built by
`PluginSet::new` shares the process-wide OCR backends, and the builder has no such method. Which is the decision?

## Considered Options

* Share one OCR registry between all sets
* Give each set its own OCR registry

## Decision Outcome

Chosen option: "Share one OCR registry between all sets", because this is what 2.0 does, and code that reads a
raster reaches OCR backends without an engine's set.

* Replaces the OCR part of ADR-0054: a set of its own has its own document extractors, post-processors, validators,
  embedding, reranker and tokenizer backends and renderers.
* `EngineBuilder::with_plugins` and `with_post_processor` build an engine with its own set. There is no
  `with_ocr_backend`.

### Consequences

* Good, because the record states what a caller gets.
* Bad, because two engines in one process cannot hold different OCR backends under one name.

### Confirmation

* The documentation and constructors of `PluginSet` in `crates/xberg/src/plugins/set.rs`.

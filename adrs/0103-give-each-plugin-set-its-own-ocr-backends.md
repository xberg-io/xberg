---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
supersedes: "0075"
amends: ["0054"]
---

# Give each plugin set its own OCR backends

## Context and Problem Statement

ADR-0054 says a `PluginSet` owns the OCR registry. ADR-0075 replaced that part with one OCR registry for the whole
process, because code that reads a raster reached OCR backends without an engine's set. Two engines in one process then
cannot read with different backends under one name. The OCR dispatch now takes the set from the extraction's
configuration. Who owns the OCR backends?

## Considered Options

* Share one OCR registry between all sets
* Give each set its own OCR registry

## Decision Outcome

Chosen option: "Give each set its own OCR registry", because every extraction can now reach its engine's set, so OCR
backends are isolated like the other plugin kinds.

* A set built by `PluginSet::new` owns an OCR registry that holds its own instances of the built-in backends.
* `EngineBuilder::with_ocr_backend` and `with_post_processor` replace a plugin of the same name in the builder's set,
  and create that set if the builder has none.
* `EngineBuilder::with_plugins` returns an error after either of them, because the given set would not hold the plugin
  and the engine would extract without it.

### Consequences

* Good, because two engines in one process can hold different OCR backends under one name.
* Good, because a caller can wrap a built-in backend for one engine.
* Bad, because a built-in backend that keeps loaded models holds them once per set.
* Bad, because the stored Tesseract OCR results stay shared: shutting down a Tesseract backend that has run removes
  them for every set.

### Confirmation

A test runs two engines with different OCR backends under one name and each reads with its own.

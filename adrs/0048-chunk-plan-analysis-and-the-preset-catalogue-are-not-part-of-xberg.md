---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Chunk-plan analysis and the preset catalogue are not part of xberg

## Context and Problem Statement

`xberg` shipped a chunk-plan analysis in `xberg::heuristics` and a preset catalogue in `xberg::presets`. Nothing in
`xberg`, its CLI or its tools called either one. v2 is the point where public paths may change. Do they stay?

## Considered Options

* Delete both and keep the heuristics that callers use
* Keep both as public API
* Keep the code and make it crate-private

## Decision Outcome

Chosen option: "Delete both and keep the heuristics that callers use", because uncalled public code is a second
implementation to maintain, and crate-private code without a caller is dead code.

* `xberg::heuristics` keeps call-mode selection, confidence scoring and multi-document boundary detection.
* `StructuredInput` loses `text_coverage` and `embedded_image_count`, which `choose_call_mode` never read.
* The `presets` Cargo feature stays, because it gates structured schema validation and finalization.
* The `presets` entry leaves the "Supported paths" list that ADR-0031 keeps in the crate docs.

### Consequences

* Good, because each remaining heuristic has one implementation.
* Bad, because a Rust caller of a removed item has to carry its own copy.

### Confirmation

`tests/supported_paths.rs` names the structured-extraction paths that remain.

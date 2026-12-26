---
status: accepted
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0053"]
---

# Delete the legacy Candle OCR config

## Context and Problem Statement

ADR 0053 keeps the key spellings of `CandleOcrConfig`. Nothing in the library reads that type or `CandleModelId`: each
Candle backend reads its own option struct from `backend_options`. Keep the type for the 2.x series, or delete it?

## Considered Options

* Delete `CandleOcrConfig` and `CandleModelId`
* Keep the types without the two fields that had no effect

## Decision Outcome

Chosen option: "Delete `CandleOcrConfig` and `CandleModelId`", because a type that no code path reads would be committed
for the whole 2.x series. This replaces the sentence of ADR 0053 about the `CandleOcrConfig` spellings. The per-backend
option structs are unchanged.

### Consequences

* Good, because the public surface holds only types that take effect.
* Bad, because Rust code that names either type stops compiling and has to use the per-backend option structs.

### Confirmation

A build fails for any code that names either type.

---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Give every field a remote caller can send one class

## Context and Problem Statement

The REST and MCP trust boundary was a set of deny-lists, so a new config field was caller-settable until someone
listed it. How is the boundary kept complete?

## Considered Options

* Keep deny-lists
* An allow-list without classes
* A table that classes every field

## Decision Outcome

Chosen option: "A table that classes every field", because a missing row can be detected, and gating and
tighten-only fields can be expressed.

* `request_security/classes.rs` gives each JSON pointer of `ExtractionConfig` and `FileExtractionConfig` a class:
  caller-allowed, operator-owned, LLM-gated, tighten-only or fixed when configured.
* In doubt the class is operator-owned.

### Consequences

* Good, because a new config field cannot become caller-settable unnoticed.
* Bad, because every new config field needs a row.

### Confirmation

* The completeness tests in `crates/xberg/src/core/config/request_security/class_tests.rs`.

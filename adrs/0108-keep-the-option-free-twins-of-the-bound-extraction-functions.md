---
status: accepted
date: 2026-12-26
decision-makers: ["Na'aman Hirschfeld"]
---

# Keep the option-free twins of the extraction functions that bindings call

## Context and Problem Statement

Per-call state (cancellation token, render admission hook, thread budget) is passed as `ExtractOptions`. Entry points
came in pairs: one without options and a `*_with_options` twin. Should every entry point take `ExtractOptions`?

## Considered Options

* Every entry point takes `ExtractOptions`
* Collapse the pairs of Rust-only entry points and keep the pairs of the functions that bindings call

## Decision Outcome

Chosen option: "Collapse the pairs of Rust-only entry points and keep the pairs of the functions that bindings call",
because no binding can construct `ExtractOptions`: it holds a token and a closure, so it is `alef(skip)`. The generator
cannot fill a skipped parameter with its default, so a function that takes it is not bound.

* The extraction methods of `Engine` and `split_and_extract` take `&ExtractOptions`; their twins are removed.
* `extract`, `extract_batch`, `extract_batch_json`, `extract_with_layout_pages` and
  `extract_with_external_redaction` at the crate root keep their `*_with_options` twins.

### Consequences

* Good, because every binding keeps the functions it calls.
* Bad, because the five pairs stay until the generator can pass a default for a skipped parameter.

### Confirmation

`crates/xberg/tests/cancellation_public_api.rs` calls every entry point that takes `ExtractOptions`, and
`rg 'fn split_and_extract_with_options' crates/xberg/src` finds nothing.

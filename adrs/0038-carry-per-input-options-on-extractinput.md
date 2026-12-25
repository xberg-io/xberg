---
status: proposed
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
supersedes: "0011"
---

# Carry per-input options on ExtractInput

## Context and Problem Statement

ADR-0011 added the `ExtractInputWithOptions` wrapper so that exhaustive `ExtractInput` literals would keep compiling.
`ExtractInput` has since gained its own `use_layout_for_markdown`, so the wrapper only adds `pdf_page_limit`, and it
costs a second family of extraction functions. Where do per-input options live in 2.0?

## Decision Drivers

* A major release may break exhaustive struct literals.
* One input type and one family of extraction functions.
* Callers that pass values through a text boundary, Swift among them, still need a JSON batch entry point.

## Considered Options

* Add `pdf_page_limit` to `ExtractInput` and delete the wrapper and its functions
* Keep the wrapper beside `ExtractInput`

## Decision Outcome

Chosen option: "Add `pdf_page_limit` to `ExtractInput` and delete the wrapper and its functions", because the reason for
the wrapper does not apply to a major release. `extract_batch_json` is the one JSON batch entry point, and it reads an
array of `ExtractInput` objects.

### Consequences

* Good, because every extraction entry point accepts the per-input options.
* Good, because a single-input call now accepts `pdf_page_limit` over JSON, MCP included.
* Bad, because exhaustive `ExtractInput` literals break once, and a new per-input option breaks them again in a later
  major release only.
* Bad, because the wrapper's JSON shape, `{"input": {...}}`, is no longer read.

### Confirmation

* `rg ExtractInputWithOptions crates packages` finds nothing once the bindings are regenerated.
* `crates/xberg/tests/input_layout_options_2367.rs` and `crates/xberg/tests/pdf_page_limit.rs` cover the two options.

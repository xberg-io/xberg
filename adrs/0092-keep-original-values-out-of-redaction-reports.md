---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep original values out of redaction reports

## Context and Problem Statement

A redaction report and the replacement tokens are meant to be kept and shared with the redacted result. A term's
category appears in both. What may they carry?

## Considered Options

* Set the category where a term is constructed
* Decide the category in the redaction engine, for every way a term arrives

## Decision Outcome

Chosen option: "Decide the category in the redaction engine, for every way a term arrives", because terms also
arrive from config files, requests and bindings.

* A term is categorised as `custom` when its label does not name it apart from its value.

### Consequences

* Good, because reports carry offsets, categories and replacements only.
* Bad, because terms without a label of their own share the `custom` category and its token numbering.

### Confirmation

* `a_term_without_its_own_label_is_reported_as_custom` in `crates/xberg/src/text/redaction/engine.rs`.

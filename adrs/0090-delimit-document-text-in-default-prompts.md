---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Delimit document text in default prompts

## Context and Problem Statement

Document text is untrusted model input, and each prompt marked its extent differently. How does a default prompt
separate instructions from the document?

## Considered Options

* Fixed tags
* Delimiters with a nonce drawn for each call
* Role separation only

## Decision Outcome

Chosen option: "Delimiters with a nonce drawn for each call", because a document cannot write a delimiter it cannot
predict.

* `utils/fence.rs` builds the delimiters. Custom templates receive the raw text.

### Consequences

* Good, because instructions go in the system message and the document in the user message, between marker lines.
* Bad, because prompts differ on every call, so a provider cannot reuse a response for byte-identical requests.

### Confirmation

* The `stage_tests` of `crates/xberg/src/llm/prompts.rs`.

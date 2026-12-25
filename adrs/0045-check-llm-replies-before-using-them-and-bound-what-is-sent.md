---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Check LLM replies before using them and bound what is sent

## Context and Problem Statement

Replies that did not match the requested schema, or that stopped at the token limit, were accepted as complete
results, and some requests grew with the size of the document. What does Xberg do with such a reply, and how large
may a request be?

## Considered Options

* Trust the provider
* Request provider-side strict mode
* Validate replies locally

## Decision Outcome

Chosen option: "Validate replies locally", because a provider may ignore a requested schema and strict mode says
nothing about a reply that was cut off.

* The JSON stages validate every reply against a schema compiled offline, with no remote or file references.
  Structured extraction with a caller's schema validates when its `strict` setting is on.
* A reply that stopped at the token limit is an error where it replaces or becomes data (translation, structured
  extraction, the JSON stages) and a warning where partial text is still useful (summary, VLM OCR).
* Per-document caps on LLM calls are opt-in.
* Hosted embedding requests are split by `batch_size`, and translation splits its input by `max_segment_chars`.

### Consequences

* Good, because no partial or malformed data is returned as a complete result.
* Bad, because a stage that used to succeed can now warn or fail.

### Confirmation

The reply validation tests in `llm/structured.rs`, and the truncation and request splitting tests of the stages that
call a provider.

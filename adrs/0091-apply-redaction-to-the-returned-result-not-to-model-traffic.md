---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Apply redaction to the returned result, not to model traffic

## Context and Problem Statement

Redaction runs as the Late post-processing stage, after steps that call a model. With a hosted provider, the
provider receives the text or images as they were read. What does redaction promise?

## Considered Options

* Document the boundary
* Add a pattern-only pass before the first model call
* Run redaction before the model stages

## Decision Outcome

Chosen option: "Document the boundary", because an earlier pass changes the input of entity detection and the
offsets of findings, and can be added when a caller needs it.

* The steps that receive unredacted text or images are VLM OCR (including the VLM fallback), the VLM reads of PDF
  regions and formulas, image captioning, the NER, summarisation, translation, page classification, chunk
  classification and image classification post-processors, `redaction.ner` with the LLM backend, and semantic-chunker
  embeddings.
* A requested redaction that cannot run is a validation error: a build without the `redaction` feature,
  `redaction.ner` in a build without `ner`, a person, organization or location category without a NER source, or a
  post-processor configuration that would not run redaction.

### Consequences

* Good, because a requested redaction that cannot run is a validation error, so a result is not returned as if
  redacted.
* Bad, because model providers see the content as read, so a caller who must avoid that configures local models, or
  extracts with redaction first and enriches the redacted result.
* Bad, because image bytes and map keys are not rewritten.

### Confirmation

* The section "What Redaction Does Not Cover" in `docs-site/src/content/docs/guides/redaction.mdx`.
* `name_categories_need_a_ner_backend` and `ner_without_the_ner_feature_is_a_validation_error` in
  `crates/xberg/src/core/config/redaction.rs`, and the
  `redaction_feature_missing*` tests in `crates/xberg/src/core/config/extraction/core.rs`.

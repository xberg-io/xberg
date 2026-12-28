---
status: accepted
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep the infallible String conversion of RerankerHead

## Context and Problem Statement

2.0.0 removes the 1.x conversions that turned an unknown config string into a default. The generated PHP binding holds
the `head` of `RerankerModelType::Custom` as a `String` and converts it with `Into`, which needs
`impl From<String> for RerankerHead`. That conversion turns an unknown value into `CrossEncoder`. Does it stay?

## Considered Options

* Keep the conversion for the generated glue
* Delete it and change the generator to use `TryFrom<&str>`

## Decision Outcome

Chosen option: "Keep the conversion for the generated glue", because generated files are never edited by hand and the
generated PHP binding does not compile without it.

* `str::parse`, `TryFrom<&str>` and serde reject an unknown head; every handwritten input boundary uses one of them.
* Handwritten code does not call `From<String>`.
* The conversion is deleted when the generator emits a fallible conversion for string-held enum fields.

### Consequences

* Good, because the PHP binding builds without a generator change.
* Bad, because the generated PHP `RerankerModelType::from_json` and `RerankerConfig::from_json` accept any `head`
  string, and an unknown one selects `CrossEncoder` without an error. The PHP `custom` factory rejects it.

### Confirmation

`reranker_head_converts_from_the_string_held_by_generated_glue` and `custom_model_deserialization_rejects_unknown_head`
in `crates/xberg/src/core/config/reranker.rs`.

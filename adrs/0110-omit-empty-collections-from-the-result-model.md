---
status: accepted
date: 2026-12-26
decision-makers: ["Na'aman Hirschfeld"]
---

# Represent result collections as vectors and omit them when empty

## Context and Problem Statement

The result model writes an empty collection in three ways: an `Option<Vec<T>>` that is `None`, a `Vec<T>` that is
skipped when empty, and a `Vec<T>` that is always written. Which form does a collection take?

## Considered Options

* `Vec<T>` with `skip_serializing_if = "Vec::is_empty"`
* `Option<Vec<T>>`, where `None` means the collection was not requested

## Decision Outcome

Chosen option: "`Vec<T>` with `skip_serializing_if = "Vec::is_empty"`", because whether a collection was requested is
readable from the config, so the result does not need a second empty form.

* A collection field of the result model is a `Vec<T>` with `#[serde(default, skip_serializing_if = "Vec::is_empty")]`.
* An absent optional value and an empty map in `ElementMetadata` are omitted, not written as `null` or `{}`.
* A field that still has the `Option<Vec<T>>` type is changed to this form; no new one is added.

### Consequences

* Good, because a consumer handles one empty form.
* Bad, because a result no longer says whether a step ran and found nothing or did not run.
* Bad, because a payload that writes `null` for one of these fields no longer deserializes.

### Confirmation

`empty_collections_are_omitted_from_the_result_model` in `crates/xberg/src/types/extraction.rs`.

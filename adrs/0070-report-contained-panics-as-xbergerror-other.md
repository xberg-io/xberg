---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Report contained panics as XbergError::Other

## Context and Problem Statement

A panic in an extractor or a blocking task unwound into the caller and reached the bindings as an opaque panic.
`XbergError` has no variant for a panic. What does a caller get?

## Considered Options

* A new public `XbergError` variant
* `XbergError::Runtime`
* `XbergError::Other`, built by one crate-private constructor

## Decision Outcome

Chosen option: "`XbergError::Other`, built by one crate-private constructor", because it changes no public type and
does not make a panic eligible for extractor fallback.

* Panics are caught at extractor dispatch, plain-text recovery included, and at the blocking-task join. They become
  `Other("internal error in <stage>: <message>")`.
* The message is cut to 200 bytes, because it can quote the text being processed.
* The result is not cached, and in a batch only the failed input is kept out of the cache. It is neither retried on
  another extractor nor recovered as plain text.
* REST responses, per-input errors included, report a contained panic as an internal panic with a fixed message and
  log the panic text.
* Each embedded-image OCR task contains its own panic, so only that image fails.
* The guards around single native PDF operations stay, because they keep partial results.

### Consequences

* Good, because the public error type does not change.
* Good, because one failing extractor, task or embedded image does not take the caller down.
* Bad, because a caller can tell a contained panic apart only by its message.
* Bad, because moving to `Runtime` later would make it fallback eligible, so that needs its own decision.

### Confirmation

* `a_panicking_extractor_returns_an_error_on_the_path_and_bytes_routes` in
  `crates/xberg/src/core/extractor/file.rs`.
* `a_task_panic_is_returned_as_an_error` in `crates/xberg/src/core/runtime.rs`.
* `a_panic_in_one_batch_item_leaves_the_other_items_cacheable` in the same file.
* `a_contained_panic_is_answered_as_an_internal_panic_without_its_message` and
  `per_input_errors_for_a_contained_panic_are_hidden` in `crates/xberg/src/api/error.rs`.
* `a_panicking_read_keeps_the_other_results_and_names_its_image` in `crates/xberg/src/extraction/image_ocr.rs`.

---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Give built-in OCR backends typed options and a separate call context

## Context and Problem Statement

One JSON map carried both the options a caller states and facts the extraction routes record about each raster, and
unknown keys were ignored. A caller could set internal facts, and a misspelled option did nothing. Where do the two
live?

## Considered Options

* Keep one free map
* Add a typed public config for each backend and public serialized fields for the facts
* Keep the JSON shape, parse it into a closed struct for each built-in backend, and record the facts in a
  non-serialized `OcrCallContext`

## Decision Outcome

Chosen option: "Keep the JSON shape, parse it into a closed struct for each built-in backend, and record the facts
in a non-serialized `OcrCallContext`", because it rejects unknown keys without a new public configuration surface
and keeps facts out of anything a request can say.

* A registered backend that is not built in keeps the free map, and receives `source_dpi`, `page_rotation_degrees`
  and `page_number` in it, its only channel.
* `source_dpi` stays a caller option, and the recorded value wins over it.
* A route that cannot map boxes out of a leveled frame fixes the page frame in the context, which built-in backends
  honor over the shared preprocessing `deskew`. PDF extraction refuses `backend_options.deskew`.
* The PDF layout route writes `enable_chart_understanding` for whichever backend reads, so parsing leaves that key
  out, while validating caller options refuses it.

### Consequences

* Good, because a misspelled option of a built-in backend fails validation.
* Good, because no config file or request body can set a per-call fact.
* Bad, because a new built-in option has to be declared in `core/config/ocr/options.rs`.
* Bad, because an in-memory key over an `OcrConfig` has to hash the context beside the serialized config.
* Bad, because a backend registered under a built-in name is validated as that built-in.

### Confirmation

* `configs_that_differ_only_in_a_recorded_resolution_hash_differently` in
  `crates/xberg/src/extractors/pdf/ocr/read_reuse_tests.rs`.
* `should_not_read_per_call_facts_from_backend_options` and `an_unknown_backend_option_fails_the_read` in
  `crates/xberg/src/ocr/tesseract_backend.rs`.
* `validate_rejects_an_unknown_option_at_the_top_level_and_on_a_stage` in `crates/xberg/src/core/config/ocr.rs`.

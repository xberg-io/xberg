---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep extracted output independent of cache state

## Context and Problem Statement

`use_cache` is off by default in the library and on in the CLI. Some OCR routes depended on the setting or on facts
recorded only while a raster is actually read, so one input could give different text. What may a cache change?

## Considered Options

* Let routes differ when caching is off
* A cache setting or a warm cache may change speed, never output

## Decision Outcome

Chosen option: "A cache setting or a warm cache may change speed, never output", because a result that depends on
what ran before cannot be reproduced or reported.

* No route is chosen by a cache setting.

### Consequences

* Good, because the library and the CLI return the same text for one input.
* Bad, because a step that needs a fact the cached entry does not hold has to read again or store the fact.

### Confirmation

* `detached_placement_is_identical_with_the_caches_cold_warm_and_off` in
  `crates/xberg/tests/ocr_detached_heading_frame_2497.rs`, which uses `assert_identical_cold_warm_and_off` from
  `crates/xberg/tests/helpers/mod.rs`.

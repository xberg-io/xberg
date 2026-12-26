---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0060"]
---

# Cache path inputs through the engine's CacheBackend

## Context and Problem Statement

ADR-0060 made `DiskCache` the engine's default `CacheBackend` but left path inputs on a separate disk cache, so a
host that replaced or disabled the backend still had path results written to disk. Which cache serves path inputs?

## Considered Options

* The injected backend
* A separate disk cache for path inputs

## Decision Outcome

Chosen option: "The injected backend", because one seam then replaces or removes all result caching.

* Replaces the consequence of ADR-0060 that path inputs use the disk cache directly.
* Path entries keep their content-and-file-name key (ADR-0079).

### Consequences

* Good, because bytes and path inputs share one policy surface.
* Bad, because a custom backend receives more traffic, and stores two payload shapes under distinct digests that it
  has to treat as opaque.

### Confirmation

* `an_injected_backend_serves_path_inputs_only_when_caching_is_on` in `crates/xberg/src/engine/mod.rs`.

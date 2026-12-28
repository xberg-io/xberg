---
status: accepted
date: 2026-12-25
decision-makers: ["Na'aman Hirschfeld"]
amends: ["0004"]
---

# The disk cache is a CacheBackend adapter and result caching is opt-in

## Context and Problem Statement

The `CacheBackend` seam (ADR-0004) defaulted to a no-op, while a second, built-in disk cache with its own keys and
policies sat beside it, and `use_cache` defaulted to `true`. A library call therefore wrote document results to disk
without being asked, and a host could not replace that cache through the seam.

## Considered Options

* Make the disk cache a `CacheBackend` adapter that the engine installs, and default `use_cache` to `false`
* Keep the no-op default backend and the separate built-in disk cache, with `use_cache` defaulting to `true`

## Decision Outcome

Chosen option: "Make the disk cache a `CacheBackend` adapter that the engine installs, and default `use_cache` to
`false`", because it gives the engine cache one policy surface and leaves persisting results to the caller.

`DiskCache` implements the seam and is the `EngineBuilder` default; `NoopCache` turns the engine cache off.
`ExtractionConfig::use_cache` defaults to `false`. The CLI `extract` and `batch` commands turn it on unless the config
file, inline JSON or a flag sets it.

### Consequences

* Good, because a host replaces or removes the disk cache through the seam.
* Good, because a default library call persists nothing.
* Bad, because the default is breaking: library, server and MCP callers have to ask for caching.
* Neutral, because path inputs still use the disk cache directly instead of the engine's backend.

### Confirmation

* `the_default_engine_writes_a_disk_entry_only_when_asked` in `crates/xberg/src/engine/mod.rs`.
* `an_entry_is_stored_under_its_namespace_and_read_back_within_its_age` in
  `crates/xberg/src/engine/seams/disk_cache.rs`.
* `crates/xberg/tests/api_consistency.rs` asserts that the default `use_cache` is `false`.

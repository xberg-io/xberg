---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Size process resources once through configure_runtime

## Context and Problem Statement

The Rayon pool, the recognition sessions, the document slots, the model thread counts and the shared Tokio runtime
exist once per process, but their sizes were read from `ExtractionConfig.concurrency`, a field of each call. The first
extraction decided, and a later call with another value was ignored. The plugin sets of ADR-0054 separate engines in
one process but cannot separate these resources. Where is the sizing set?

## Decision Drivers

* A sizing that cannot be applied is an error, not silently ignored.
* A caller can still limit how much one call fans out.
* Existing CLI and server config files with a `[concurrency]` section keep working.

## Considered Options

* One process-wide `configure_runtime`, and a per-call thread budget on `ExtractOptions`
* Keep `ExtractionConfig.concurrency` and let the first call win
* A thread pool and recognition limit per engine

## Decision Outcome

Chosen option: "One process-wide `configure_runtime`, and a per-call thread budget on `ExtractOptions`", because it
states which setting is process-wide and which belongs to a call. A pool per engine would multiply the threads and the
resident recognition sessions by the number of engines.

* `configure_runtime`, also reached through `EngineBuilder::with_concurrency`, sets the thread budget and the
  concurrent recognition limit. It fails when a value is zero, differs from an accepted configuration, or differs from
  what the pools are already built with. A repeat of the accepted values succeeds.
* `ExtractionConfig.concurrency` is removed.
* `ExtractOptions::max_threads` limits the fan-out of one call, and `EngineBuilder::with_default_max_threads` sets its
  default for an engine. Neither resizes a pool.
* Config files of the CLI and the servers keep a `[concurrency]` section. Their loaders return it beside the
  `ExtractionConfig` and the host passes it to `configure_runtime`. `ExtractionConfig::from_file` and `discover` reject
  the section as an unknown field.

### Consequences

* Good, because a conflicting sizing is reported to the caller.
* Good, because every field of `ExtractionConfig` applies to the call that carries it.
* Bad, because code that set `ExtractionConfig.concurrency`, and API or MCP requests that send `concurrency`, now fail.
* Bad, because one process cannot run two sizings. Run one process for each.

### Confirmation

Tests check that a different second value fails and, in a child process, that a value the built pools do not have
fails. Others check that a `concurrency` key is an unknown field of `ExtractionConfig` and of a caller's request, that
`from_file_with_runtime` returns the section and `from_file` rejects it, and that the CLI commands that load a config
apply its limits.

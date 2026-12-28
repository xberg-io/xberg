---
status: proposed
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Build one ONNX Runtime environment in xberg and let Sceptre adopt it

## Context and Problem Statement

ONNX Runtime allows one environment per process, and only an environment built with a global thread pool lets all
sessions share one pool. In builds with `sceptre-ocr-ort`, which `full` includes, xberg took the environment Sceptre
built, so every session owned a thread pool. Who builds the environment?

## Considered Options

* Sceptre accepts an environment or thread-pool options that xberg passes to it
* xberg builds the environment first and Sceptre adopts it, as PaddleOCR and GLiNER do
* Keep Sceptre's environment and document that these builds have no shared pool

## Decision Outcome

Chosen option: "xberg builds the environment first and Sceptre adopts it", because xberg stays the single owner and
every library receives the environment the same way.

* `ort_environment` in `crates/xberg/src/inference/discovery.rs` builds the environment with the global thread pool in
  every build and hands it to `sceptre::adopt_ort_environment`, added in Sceptre 0.11.1.
* The Sceptre OCR route calls `ort_environment` before it creates its first session.
* A Rust host that requests `sceptre::ort_environment` before xberg's first model load keeps Sceptre's environment,
  which xberg then uses. No shared pool exists in that process.

### Consequences

* Good, because `OrtSessionOptions::max_threads` sizes one pool for every ONNX Runtime session in every build.
* Bad, because the thread budget of the Sceptre backend no longer caps its inference threads.
* Bad, because the guarantee depends on xberg running before any direct use of Sceptre.

### Confirmation

`should_build_the_shared_pool_on_the_sceptre_ocr_route` and `should_run_sceptre_after_xberg_initialization` in
`crates/xberg/src/inference/discovery/sceptre_tests.rs` assert one environment and an active shared pool.

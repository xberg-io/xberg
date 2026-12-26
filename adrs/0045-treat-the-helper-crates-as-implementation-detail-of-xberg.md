---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Treat the helper crates as implementation detail of xberg

## Context and Problem Statement

`xberg-tesseract`, `xberg-paddle-ocr`, `xberg-gliner`, `xberg-candle-ocr` and `xberg-libwpd` publish with the workspace
version, so everything they export would become a semver commitment at 2.0.0. They exist to serve `xberg`, yet some of
their signatures name types from `ort` and `candle-core`, and two of them need the same fork guard. What do these crates
promise to callers other than `xberg`?

## Decision Drivers

* A major bump of `ort` or `candle-core` should not force a breaking release of a public surface nobody asked for.
* `xberg` must share one ONNX Runtime environment with the helper crates, so some signatures have to name `ort` types.
* The fork guard is small, and a further published crate is a lasting cost.

## Considered Options

* Implementation detail of `xberg`: no stability guarantee outside the items `xberg` uses
* Supported public APIs, each with its own semver promise

## Decision Outcome

Chosen option: "Implementation detail of `xberg`", because the crates are published only so that `xberg` can depend on
them, and a smaller surface can be kept sound.

* Each helper crate states in its README and crate documentation that it is an implementation detail of `xberg`, with no
  stability guarantee outside the items `xberg` uses. Public items are reduced to what `xberg`, the crate's own tests and
  documented probes need.
* `adopt_ort_environment` and `adopt_environment_with_shared_thread_pool` stay public, because the helper crates must
  share the `ort` environment type with `xberg`, but are `#[doc(hidden)]`. The other signatures that have to name `ort`
  or `candle_core` types are `#[doc(hidden)]` too. Public error enums are `#[non_exhaustive]`; `ort` and `candle_core`
  errors are boxed.
* `xberg-paddle-ocr` and `xberg-gliner` keep their own copies of `fork_safety.rs` instead of sharing it through another
  crate. A test fails when the two copies differ.

### Consequences

* Good, because internals and dependency versions can change without a breaking-change promise to outside callers.
* Good, because the hidden items keep third-party types out of the rendered documentation.
* Bad, because hidden items are still reachable, and a caller who uses them can be broken by a dependency bump.
* Bad, because a fix to the fork guard has to be made in every copy, and the copy in `xberg` is not covered by the test.

### Confirmation

* `crates/xberg-paddle-ocr/tests/fork_safety_copies.rs` compares the two helper copies of `fork_safety.rs` byte for byte.
* Review checks that a new public item in a helper crate has a caller in `xberg` or a documented reason to be public.

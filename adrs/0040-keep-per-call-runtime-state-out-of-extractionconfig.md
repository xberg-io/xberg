---
status: proposed
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep per-call runtime state out of ExtractionConfig

## Context and Problem Statement

`ExtractionConfig` mixed serializable settings with a cancellation token, shared budgets, a callback and a source name.
A JSON round trip or merge silently dropped them, and a caller could not tell a setting from engine state. Where does
per-call state live in 2.0?

## Decision Drivers

* Every public field of the config survives serialization.
* Callers keep building the config with `..Default::default()`, which needs every field to be `pub`.
* Cancellation and render admission stay available to Rust callers.

## Considered Options

* Caller handles on `ExtractOptions`, engine state in one opaque `runtime` field
* Keep the state as separate fields on `ExtractionConfig` until 3.0
* A context parameter passed through every extractor

## Decision Outcome

Chosen option: "Caller handles on `ExtractOptions`, engine state in one opaque `runtime` field". The handles a caller
supplies, cancellation and render admission, travel on `ExtractOptions`. State the engine carries lives in
`ExtractionConfig::runtime`, an `ExtractionRuntime` with private contents that is never serialized. A context parameter
was rejected because it would have to be threaded through nearly every extractor.

`ExtractionConfig::cancel_token` is removed in 2.0. This replaces the earlier plan to remove it in 3.0.

### Consequences

* Good, because every other public field is configuration.
* Good, because new engine state does not change the public shape of the config.
* Bad, because a caller that set `cancel_token` has to move to `ExtractOptions::with_cancel` in 2.0.

### Confirmation

Review checks that a new public field of `ExtractionConfig` is serializable configuration.

---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Start servers from one ServerConfig with one router and one serve function

## Context and Problem Statement

The API had several router and serve functions that took different subsets of the settings, and some read environment
variables on their own. How is a server configured in 2.0?

## Decision Drivers

* A setting has one place to be given.
* An embedder can see every setting a server runs with.
* A server never starts open by accident.

## Considered Options

* One ServerConfig, one router, one serve function
* Keep the family of router and serve constructors

## Decision Outcome

Chosen option: "One ServerConfig, one router, one serve function", because every setting is then given in one place. `api::router` and `api::serve` take an `ExtractionConfig` and a `ServerConfig`. The server variables are read in
`core/server_config/env.rs` and applied by `ServerConfig::apply_env_overrides`; only the CLI discovers config files.
`api::serve` and `api::router` return an error when `XBERG_API_TOKEN` is set and was not applied.

### Consequences

* Good, because the CLI, doctor and embedders resolve the same settings.
* Bad, because an embedder that relied on the environment has to call `apply_env_overrides`.

### Confirmation

Review checks that `api/` and `mcp/` read no server variable themselves, and startup tests cover the refusal.

## Pros and Cons of the Options

### One ServerConfig, one router, one serve function

* Good, because every setting is visible in one value.
* Bad, because it breaks every caller of the removed functions.

### Keep the family of router and serve constructors

* Good, because existing callers keep compiling.
* Bad, because each new setting needs another constructor or a hidden environment read.

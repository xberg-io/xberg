---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Declare the Rust version the toolchain builds with

## Context and Problem Statement

`Cargo.toml` declared `rust-version = "1.99"` while `rust-toolchain.toml` pinned 1.100.1 and no job built with
1.99, so the declared minimum was an untested claim.

## Considered Options

* Declare the version CI builds with.
* Keep 1.99 and add a job that builds with it.

## Decision Outcome

Chosen option: "Declare the version CI builds with", because a declared minimum that nothing builds with can
stop being true without any signal.

### Consequences

* Good, because the declared version is one that a job compiles.
* Bad, because every toolchain minor bump raises the minimum for users of the crates.

### Confirmation

`scripts/ci/test_publish_workflow_contracts.py` fails when `rust-version` in `Cargo.toml` and the channel in
`rust-toolchain.toml` differ in major.minor.

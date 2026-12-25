---
status: proposed
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0031"]
---

# Publish the caller-config policy at core::config::policy

## Context and Problem Statement

A server that accepts extraction config from its callers has to refuse the settings only the operator may set, merge the
rest over its own config and keep its limits. `xberg` does this for its REST API and MCP server, but the functions are
private, so an embedder with its own server keeps a parallel copy that falls behind. What does `xberg` expose?

## Decision Drivers

* An embedder refuses the same fields as the built-in servers.
* A refusal is typed, so a server can point at the setting without parsing the message.
* The list of refused fields can grow as settings are added.

## Considered Options

* A public `core::config::policy` module with the resolve and adopt functions and a typed `PolicyError`
* Each embedder keeps its own copy of the policy

## Decision Outcome

Chosen option: "A public `core::config::policy` module", because one copy of the policy cannot drift. It holds
`resolve_caller_extraction_config`, `resolve_remote_caller_extraction_config`, `adopt_operator_policy` and
`PolicyError`, compiles with the `api` or `mcp` feature, and is on the supported-paths list of ADR-0031.

Which fields are refused is not part of the contract: it may tighten in any minor release.

### Consequences

* Good, because a new operator-owned setting is refused by every embedder once it upgrades.
* Bad, because a minor release can start refusing a request that an embedder accepted before.

### Confirmation

`crates/xberg/tests/supported_paths.rs` names the module's public items, and the tests in
`crates/xberg/src/core/config/policy.rs` pin the pointer and message of a refusal.

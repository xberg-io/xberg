---
status: accepted
date: 2026-12-30
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep the API and MCP server modules in xberg for 2.0

## Context and Problem Statement

The API and MCP front ends share cache administration, remote input policy and authentication. The `service` module
also serves clients outside either transport, including the CLI and bindings. Shared extraction types derive
`utoipa::ToSchema` when `api` is enabled. The CLI starts servers through `xberg::api` and `xberg::mcp`, and generated
bindings forward `api`, `api-types` and `mcp` features and use types from `xberg::api`.

## Considered Options

* Keep the API and MCP modules and their shared support in `xberg` for 2.0.
* Extract the API and MCP front ends into an `xberg-server` crate before 2.0.

## Decision Outcome

Chosen option: "Keep the API and MCP modules and their shared support in `xberg` for 2.0", because a crate split
would require changing the public import and feature wiring or introducing a lower-level crate to avoid a dependency
cycle. An `xberg-server` that uses extraction and shared types from `xberg` cannot also be a dependency of `xberg`
for compatibility re-exports. Keeping the public entry points in `xberg` lets CLI and binding packages retain their
current dependency on it. The `api` and `mcp` features continue to select the transports, and `api-types` remains
available without either transport. Shared authentication remains transport-neutral in `core::server_auth`.

### Consequences

* Good, because Rust clients, CLI builds and generated bindings can keep their existing feature selections, import paths and package dependencies.
* Bad, because enabling the HTTP API still ties OpenAPI schema derives on shared types to the `api` feature. A later split must first establish a shared type and policy boundary.

### Confirmation

The module exports in `crates/xberg/src/lib.rs`, the feature forwarding in `crates/xberg-cli/Cargo.toml` and
`crates/xberg-ffi/Cargo.toml`, and the CLI calls in `crates/xberg-cli/src/commands/server.rs` verify the public and
packaging boundary. The `api,tokio-runtime` and `server` legs in `scripts/ci/rust/feature-matrix.txt` check compilation.
The `openapi_spec` and `mcp_integration` tests cover the generated HTTP schema and MCP behavior.

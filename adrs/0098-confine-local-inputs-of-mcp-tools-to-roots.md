---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Confine local inputs of MCP tools to roots

## Context and Problem Statement

An MCP tool call is often chosen by an agent, not typed by the operator. Which local files may it name?

## Considered Options

* Any file, on the stdio transport
* Only configured roots
* The client's declared roots on stdio, otherwise configured roots

## Decision Outcome

Chosen option: "The client's declared roots on stdio, otherwise configured roots", because it follows what the user
already granted the client.

* Paths and `file://` URIs are canonicalised and have to lie inside a root.
* Without client roots, the roots are `XBERG_MCP_ROOTS` or `[mcp] roots`, else the working directory unless it is
  the filesystem root. Over HTTP the client is never asked.

### Consequences

* Good, because a tool call cannot read files outside the granted directories.
* Bad, because files elsewhere need a setting.
* Bad, because MCP roots is deprecated by SEP-2577, so the configured setting is the long-term path.

### Confirmation

* `should_reject_local_inputs_that_resolve_outside_the_roots` and
  `should_resolve_a_symlink_before_comparing_it_with_the_roots` in `crates/xberg/src/mcp/server.rs`.
* `configured_roots_win_and_a_filesystem_root_is_never_implicit` in `crates/xberg/src/mcp/roots.rs`.

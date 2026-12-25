---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Bound MCP extraction output and send it once

## Context and Problem Statement

A tool result is read into a model's context. Where does the document content go, and how much of it?

## Considered Options

* Content in both the text block and the structured content
* Content only in the structured content
* Content only in the text block, cut at a limit

## Decision Outcome

Chosen option: "Content only in the text block, cut at a limit", because the content then costs context once and has
a bound.

* The text block is cut at `max_output_chars`, 100,000 by default and at most 1,000,000.
* The structured content carries an allow-list of metadata, `truncated` and `total_chars`.

### Consequences

* Good, because a large document cannot flood the context.
* Bad, because a cut text block is not parseable JSON.
* Bad, because metadata is not covered by the limit.

### Confirmation

* The `max_output_chars` tests in `crates/xberg/src/mcp/server.rs`.

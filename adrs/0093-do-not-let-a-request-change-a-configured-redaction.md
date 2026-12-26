---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Do not let a request change a configured redaction

## Context and Problem Statement

REST and MCP requests merge over the server's config, and redaction protects data. May a request change the
redaction the operator configured?

## Considered Options

* Merge only stricter values
* Use the server's value and ignore the request's
* Refuse a different value

## Decision Outcome

Chosen option: "Refuse a different value", because strictness is not defined across categories, strategy, entity
detection and patterns, and ignoring a value would let a caller believe it applied.

* When the server configures redaction, a request may only restate it, and post-processor settings that would keep
  it from running are replaced with the server's.
* Without a server redaction a request may set one, which per-input configs cannot change.

### Consequences

* Good, because a configured redaction applies as the operator wrote it.
* Bad, because a caller cannot add terms to it for one request; the operator puts them in the server config.

### Confirmation

* `should_keep_the_configured_redaction_when_a_request_omits_clears_or_restates_it` and
  `should_let_a_request_set_redaction_when_the_server_configures_none` in
  `crates/xberg/src/core/config/request_security/tests.rs`.

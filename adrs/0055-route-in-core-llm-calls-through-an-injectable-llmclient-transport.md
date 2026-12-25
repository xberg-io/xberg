---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0004"]
---

# Route in-core LLM calls through an injectable LlmClient transport

## Context and Problem Statement

ADR-0004 keeps `LlmClient` a standalone Rust primitive, not `Engine` configuration. In-core stages build their own
provider clients, so a host cannot budget, audit or reroute their requests. How does a host reach every LLM call that
an engine makes?

## Considered Options

* A transport injected on `EngineBuilder`
* A standalone primitive with documented gaps
* A client field on every LLM configuration
* An explicit argument through the pipeline

## Decision Outcome

Chosen option: "A transport injected on `EngineBuilder`", because plugin traits and public stage functions cannot take
an extra argument.

* The `LlmClient` trait has `chat`, `embed` and `rerank` over provider-neutral types, all of them required.
* `EngineBuilder::with_llm_client` scopes the client for one operation, and the operation-context helpers carry it
  across tasks and threads.
* A public function called outside an engine operation uses the default client, `LiterLlmClient`; `complete_text` and
  `complete_with_json_schema` always use it.
* Provider-specific request shaping belongs to `LiterLlmClient`. Checking the reply belongs to the caller of the trait.

### Consequences

* Good, because every LLM call an engine runs passes one point.
* Bad, because a new spawn site that can reach an LLM has to use the inherit helper.
* Bad, because the client is not part of any cache key: a host that reroutes requests sets
  `ExtractionConfig::cache_namespace`.
* Bad, because existing implementers of the trait have to be rewritten.

### Confirmation

* `rg 'create_client\(' crates/xberg/src --glob '!**/llm/client*'` shows only `LiterLlmClient` and the VLM OCR
  configuration probe.
* The `llm_client_seam` tests assert that an engine's LLM requests reach the injected client and no provider.

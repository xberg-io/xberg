---
status: accepted
date: 2026-12-25
decision-makers: ["Na'aman Hirschfeld"]
amends: ["0004"]
---

# Pass a structured cache key through CacheBackend

## Context and Problem Statement

`CacheBackend` (ADR-0004) took an opaque string key. The key derivation normalizes the cache settings, and a backend
had no other route to `ExtractionConfig::cache_namespace` or to the request's age limit, so a multi-tenant backend
could not scope its entries.

## Considered Options

* A `CacheKey` struct with namespace, digest and maximum age
* Keep the string key and prefix it with the namespace
* Add further parameters to `get` and `put`

## Decision Outcome

Chosen option: "A `CacheKey` struct with namespace, digest and maximum age", because a prefixed string would make every
backend parse it, and positional parameters would break implementers again for each new field.

`get` and `put` take `&CacheKey`. The type is `#[non_exhaustive]` and built with `CacheKey::new` and its `with_*`
methods. The digest still differs between namespaces, so a backend that ignores `namespace` keeps them separate.

### Consequences

* Good, because later fields are additive.
* Bad, because every existing `CacheBackend` implementation has to change once, including the one in xberg-enterprise.

### Confirmation

* `crates/xberg/tests/supported_paths.rs` names `CacheKey` and its constructors.
* `the_cache_namespace_and_max_age_reach_the_backend_from_single_and_batch_extraction` in
  `crates/xberg/src/engine/mod.rs` checks that the namespace and age limit arrive in `get` and `put`.

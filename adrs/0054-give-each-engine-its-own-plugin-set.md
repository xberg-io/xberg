---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0004"]
---

# Give each engine its own plugin set

## Context and Problem Statement

The eight plugin registries and the post-processor lifecycle state are process-wide statics. Two engines in one process
cannot use different OCR backends or post-processors, tests need task-local overrides and child processes to isolate
themselves, and seeding the built-ins could replace a plugin the caller had registered. ADR-0004 lets `EngineBuilder`
inject only a cache backend and a progress sink. Who owns plugin state?

## Decision Drivers

* Two engines in one process can hold different plugins under the same name.
* The crate-level register functions and every language binding keep working.
* A missed hop to another thread must not silently fall back to the wrong plugins.

## Considered Options

* Keep the registries process-wide only
* A per-engine `PluginSet` carried on the call's config
* A per-engine `PluginSet` held in a task-local

## Decision Outcome

Chosen option: "A per-engine `PluginSet` carried on the call's config", because the config already crosses `spawn`,
`spawn_blocking` and rayon, while a task-local does not and a missed hop would silently use the default set.

* A `PluginSet` owns the OCR, embedding, reranker, tokenizer, document extractor, post-processor, validator and renderer
  registries, and the post-processor lifecycle state.
* The crate-level functions (`register_ocr_backend` and the rest) act on the default set, which `Engine::new_default` and
  the crate-level extraction functions use.
* `EngineBuilder::with_plugins`, `with_ocr_backend` and `with_post_processor` build an engine with its own set. That
  engine neither sees nor changes the default set.
* The engine puts its set in `ExtractionConfig::runtime` (ADR-0052) on its own copy of the config, only when it is not
  the default set.
* A name is registered once per kind. `register` on a name in use is an error; `replace` swaps the plugin and shuts the
  old one down.
* The crate-level functions call a plugin's `initialize` and `shutdown` outside the registry lock.
* Dropping a set does not shut its plugins down, because one plugin may be registered in several sets.
* A non-default set bypasses the extraction caches unless it declares a cache identity, which becomes part of the cache
  keys.
* Language bindings see only the default set.
* A plugin that passes the configuration it was given to `xberg::extract` stays on that engine's set, because the set
  travels on the configuration and the default engine leaves it there. A configuration built from scratch uses the
  default set.

This amends ADR-0004: the engine builder takes plugins as well as a cache backend and a progress sink.

### Consequences

* Good, because a Rust caller can isolate plugins per engine without reaching into the global registries.
* Good, because the free functions and bindings behave as before for registration under free names.
* Bad, because `register` over a name in use, built-ins included, is now an error. Rust callers use `replace_*`; other
  languages unregister first.
* Bad, because every function that dispatches to a plugin has to be handed the set.

### Confirmation

A test runs two engines with different OCR backends under one name and each uses its own. A source test fails on a
`get_*_registry()` call in non-test dispatch code outside an explicit allow-list.

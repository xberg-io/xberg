---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Cache a result only when its key describes every input

## Context and Problem Statement

A result depends on more than the bytes and the serialized configuration: plugins, files beside the input, the file
name and state that is not serialized. A plugin name does not identify its behavior. When may a result be cached?

## Considered Options

* Ask each plugin for a cache identity
* Describe what can be described in one fingerprint and do not cache the rest

## Decision Outcome

Chosen option: "Describe what can be described in one fingerprint and do not cache the rest", because an identity
that each plugin author has to keep correct fails silently as a stale result.

* `config_fingerprint` keys bytes and path inputs: the configuration as JSON with sorted keys and sorted set values,
  the MIME type and the non-serialized state that shapes output.
* Custom plugins, redaction findings files, visitors and plugin models have no fingerprint. An extractor that reads
  a file beside the input blocks publication.
* A set built by `PluginSet::new` may declare `with_cache_identity`, which stands for its extractors,
  post-processors and validators. Custom renderers, custom OCR backends and plugin embedding or tokenizer models
  still turn caching off. The default set has no identity.
* A path key holds the content and the file name. Size and modification time are not checked.

### Consequences

* Good, because a plugin without a declared identity, once replaced or newly registered, cannot be served a result it
  did not produce.
* Good, because both cache routes use one rule.
* Bad, because a host with a custom plugin loses result caching, unless the plugin is an extractor, post-processor or
  validator of a set with a declared identity.
* Bad, because the caller has to change that identity when the behaviour of such a plugin changes.
* Bad, because a new non-serialized setting that shapes output has to be added to the fingerprint.

### Confirmation

* `crates/xberg/tests/cache_custom_plugins.rs`.
* The tests in `crates/xberg/src/core/extractor/cache_key.rs`.

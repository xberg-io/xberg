---
status: proposed
date: 2026-12-16
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
amends: ["0004"]
---

# Support a named list of Rust paths outside the crate root

## Context and Problem Statement

`xberg` declares most of its modules `pub`, so every internal module path is reachable, and nothing says which
paths a Rust caller may rely on. xberg-enterprise uses dozens of them, among them the structured-extraction steps of
`engine::structured`, GLiNER model manifests, model managers and MIME validation, so moving a file can break it. v2 is
the point where paths may change (xberg-io/xberg#4263). Which paths does semantic versioning cover, and how do they
stay out of the language bindings?

## Decision Drivers

* Every path xberg-enterprise uses has a supported equivalent before an old one moves.
* The binding surface does not change.
* The list is short enough to keep, and a removal fails a check instead of reaching a release.

## Considered Options

* A named list: the crate root plus listed module paths, with short re-exports for items in internal submodules
* Re-export every used item at the crate root
* Treat every public path as supported

## Decision Outcome

Chosen option: "A named list: the crate root plus listed module paths, with short re-exports for items in internal
submodules", because it covers what callers use without freezing the whole module tree.

Accepting this record accepts two commitments:

* Covered items break only in a major release. Covered are the functions, types, traits and constants defined or
  re-exported at the crate root, not the modules declared there, and the items in the "Supported paths" section of the
  `crates/xberg/src/lib.rs` docs. Other public paths carry no promise.
* Types owned by other crates are excluded, whether re-exported at the root (`crawlberg`, `html_to_markdown_rs`,
  `tree_sitter_language_pack`) or carried in an error variant (`ort::Error` and `image::ImageError` in `LayoutError`).

The list is kept as follows:

* `xberg::structured` is the supported path of the six steps in `engine::structured`.
* An item in an internal submodule gets a re-export in the nearest listed module or at the root, not a moved
  definition, so the old path keeps working.
* A listed item is Rust only unless a binding already exposed it. New items carry `alef(skip)` at their definition.
  A root re-export of one is written `pub use crate::...`, which alef does not follow.

This amends ADR-0004, which kept the six engine seams out of `lib.rs` and made no stability promise for them. The seam
traits still in the crate stay at `engine::seams`, are not re-exported at the root, and are now on the list. The seams
and `structured` stay off the binding surface, and the `[crates.exclude]` entries in `alef.toml` still apply.

### Consequences

* Good, because internal modules can be reorganized while the listed paths hold.
* Good, because names that clash at the root stay apart, for example `embeddings::EmbeddingBackend` (an enum) and the
  root `EmbeddingBackend` plugin trait.
* Bad, because an item can have two public paths until the old one is removed.
* Bad, because the list is maintained by hand: a new supported path needs the docs entry and a line in the test.

### Confirmation

* `crates/xberg/tests/supported_paths.rs` names each item the docs list by name and every public item of
  `structured`, gated on their features, so removing one fails to compile. For async functions it catches removal
  only, not a signature change. It does not cover what the docs list as a group (the types `core::config` exports) or
  items that were already at the root; review does.
* `mise run alef:verify` fails when a re-export changes the generated bindings.

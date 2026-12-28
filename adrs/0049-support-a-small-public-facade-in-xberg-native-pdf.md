---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Support a small public facade in xberg-native-pdf

## Context and Problem Statement

`xberg-native-pdf` is published at the workspace version with almost every module public, so any
change to an internal is a breaking change, and it carried subsystems that nothing used. Its
consumers are `xberg` and an enterprise build that uses `PdfDocument`. What does semantic versioning
cover in this crate?

## Decision Drivers

* `xberg` on crates.io depends on the crate, so it stays published.
* Internals can change without a major release.
* The integration tests and fuzz targets still reach the internals they exercise.
* Rewriting the imports of `xberg` is not a precondition.

## Considered Options

* Publish a small facade and hide the other modules from the documentation.
* Apply semantic versioning to every public module.
* Stop publishing the crate.
* Expose the internals behind a feature meant only for tests.

## Decision Outcome

Chosen option: "Publish a small facade and hide the other modules from the documentation", because
it narrows what is promised while the crate stays published and its consumers keep compiling.

* Semantic versioning covers the items re-exported at the crate root and the modules `content`,
  `document`, `elements`, `error`, `extractors`, `fonts`, `geometry`, `layout`, `limits`, `object`,
  `optional_content`, `pipeline`, `rendering`, `structure`, `text` and `xfa`.
* `#[doc(hidden)]` modules and items are public for `xberg`, tests and fuzz targets, and are not
  covered.
* Modules that no code outside the crate needs are private.
* Subsystems with no consumer are deleted.

### Consequences

* Good, because the promise is written down and the documentation shows only what it covers.
* Bad, because a hidden item is still reachable, and a caller who uses one can break on any release.
* Bad, because the facade modules are large, so much of the crate is still covered.

### Confirmation

`crates/xberg-native-pdf/tests/supported_surface.rs` names every root re-export and one item of each
facade module, so removing one stops the test compiling.

## Pros and Cons of the Options

### Publish a small facade and hide the other modules from the documentation

* Good, because it changes no import in `xberg`.
* Bad, because hiding is a convention the compiler does not enforce.

### Apply semantic versioning to every public module

* Good, because no caller is surprised.
* Bad, because ordinary internal changes become major releases.

### Stop publishing the crate

* Good, because no outside compatibility promise is needed.
* Bad, because `xberg` could no longer be published to crates.io.

### Expose the internals behind a feature meant only for tests

* Good, because the compiler enforces the boundary.
* Bad, because `xberg` uses many of the internals, so it would have to enable the feature too.

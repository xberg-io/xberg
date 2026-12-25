---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep native PDF resource limits in one per-document type

## Context and Problem Statement

`xberg-native-pdf` bounded its work with constants repeated across modules, process-wide setters,
environment variables and a `ParserOptions` type whose values never reached most decodes. The same
limit had different values on different paths, a caller could not set a bound for one document
without changing it for every other, and a long parse or render could not be stopped. Where should
the bounds and the stop signal live?

## Decision Drivers

* Every advertised limit is enforced on every path that does the bounded work.
* Two documents open in one process can have different limits.
* A default extraction produces the output it did with the previous bounds where they agreed.
* The crate builds for `wasm32-unknown-unknown`.
* No new binding surface.

## Considered Options

* One `ResourceLimits` value given when a document is opened.
* A thread-local scope that the readers consult.
* Keep `ParserOptions` and the process-wide setters.
* Add native PDF fields to `SecurityLimits`.

## Decision Outcome

Chosen option: "One `ResourceLimits` value given when a document is opened", because it is the only
option in which a bound belongs to the document it protects and reaches every thread that reads it.

* `ResourceLimits` holds only limits that are enforced, and is set on open.
* There are no process-wide setters. One environment variable,
  `XBERG_NATIVE_PDF_MAX_DECOMPRESS_MB`, feeds only the decompression default.
* Xberg derives the value from `SecurityLimits`, and keeps the native default for a field the caller
  left unchanged, because the default `max_content_size` is below the native decode bound.
* Cancellation is a closure the caller supplies. It is not a deadline: `Instant::now()` is not
  available on `wasm32-unknown-unknown`, and the caller owns its time limits. Xberg raises it for a
  cancelled token and not for a reached time limit, which keeps the pages already read.
* A reader asks the closure before the first operator of a content stream and every 4,096 operators
  after it, and reports `Error::Cancelled`.

### Consequences

* Good, because a limit is stated once and tested once.
* Good, because a cancelled extraction stops inside a page, not only between pages.
* Bad, because every internal read has to be passed the document's limits, and a free parse function
  that takes none uses the defaults and cannot be interrupted.
* Bad, because work outside the operator loops, such as one large image decode, is not interrupted.

### Confirmation

Each limit has a test that opens a document with a lowered value and observes it, in
`crates/xberg-native-pdf/tests/resource_limits.rs` and beside the reader that enforces it. The
mapping from `SecurityLimits` is tested in `crates/xberg/src/pdf/native/limits.rs`.

## Pros and Cons of the Options

### One `ResourceLimits` value given when a document is opened

* Good, because the value travels with the document across threads.
* Bad, because it changes the signatures of internal parse functions.

### A thread-local scope that the readers consult

* Good, because no signature changes.
* Bad, because a read on another thread, or outside the scope, silently runs with the defaults.

### Keep `ParserOptions` and the process-wide setters

* Good, because nothing breaks.
* Bad, because one caller's setting changes every other caller's extraction.

### Add native PDF fields to `SecurityLimits`

* Good, because callers configure everything in one place.
* Bad, because it changes every language binding; it can be added later without changing this
  decision.

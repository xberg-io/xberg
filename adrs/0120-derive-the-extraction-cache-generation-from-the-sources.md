---
status: proposed
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Derive the extraction cache generation from the sources

## Context and Problem Statement

A cached result must not outlive the code that produced it. A hand-kept `CACHE_SCHEMA_VERSION` with one comment line
per bump marked such changes. It conflicted on almost every merge and depended on an author noticing that a change
alters output. `XBERG_BUILD_ID` covers git checkouts, but it is empty in published and vendored builds. What marks the
cache generation?

## Considered Options

* Keep the hand-bumped constant
* Derive the generation from a hash of the sources at build time

## Decision Outcome

Chosen option: "Derive the generation from a hash of the sources", because it needs no author and no git metadata.

* `build.rs` of `xberg` hashes the sorted relative paths and contents of `src`, `stopwords`, `Cargo.toml` and the build
  script, with `\r\n` read as `\n`.
* Each workspace crate whose code can change output hashes its own package the same way and exposes the value as a
  hidden `SOURCE_HASH` constant. `cache_version_tag` mixes in the constants of the crates the build links. A constant
  works where a build script cannot read a sibling package, and it needs no `links` key.
* Every one of these packages holds a copy of `source_hash.rs`, as ADR 0045 does for the fork guard.
* `CACHE_SCHEMA_VERSION`, its history list and the pinned golden-output hashes are removed.

### Consequences

* Good, because a change of the hashed sources retires older entries without a manual step.
* Bad, because a change that does not alter output, such as a comment or a test, retires them too.
* Bad, because third-party dependency versions are not hashed. A git build covers them through `XBERG_BUILD_ID`; a
  published build whose consumer updates a dependency alone keeps serving its earlier entries.
* Bad, because a new workspace crate that shapes output has to be added to the list in `cache/version.rs`.

### Confirmation

The tests in `crates/xberg/src/cache/version.rs`: a changed generation changes the tag, the compiled hash equals the
hash of the sources, the hash ignores the checkout path and line endings, and the copies of `source_hash.rs` are
identical.

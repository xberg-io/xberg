---
status: accepted
date: 2026-12-26
decision-makers: ["Na'aman Hirschfeld"]
---

# Mark result, metadata, error and growing config enums non-exhaustive

## Context and Problem Statement

A new variant of a public enum breaks every downstream `match` that has no wildcard arm, so a variant could only be
added in a major release. Which public enums accept new variants within a major version?

## Considered Options

* Mark every result, metadata and error enum, and the config enums that will grow, `#[non_exhaustive]`
* Keep the enums exhaustive and add variants only in major releases

## Decision Outcome

Chosen option: "Mark every result, metadata and error enum, and the config enums that will grow,
`#[non_exhaustive]`", because these sets follow the formats, models and backends the library reads, which change
between major releases.

* Results and metadata: `FormatMetadata`, `NodeContent`, `AnnotationKind`, `ImageKind`, `ElementType`, `ChunkType`,
  `PiiCategory`, `EntityCategory`, `UriKind`, `RevisionKind`.
* Errors: `LayoutError`, `SecurityError`, `RasterizeError`.
* Config: `OutputFormat`, `TableModel`, `LayoutDetectionModel`, `OcrBackendType`.
* A new public enum of one of these kinds carries the attribute from the start.

### Consequences

* Good, because a variant can be added in a minor release.
* Bad, because a `match` outside `xberg`, including in the binding crates, needs a wildcard arm and the compiler no
  longer points at it when a variant is added.

### Confirmation

`rg -U '#\[non_exhaustive\]\npub enum' crates/xberg/src` lists every enum above.

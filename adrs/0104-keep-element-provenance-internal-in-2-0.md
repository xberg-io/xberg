---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep element provenance internal in 2.0

## Context and Problem Statement

A PDF result can be assembled from the text layer, OCR reads and vision-language model reads. A table is left out
when the element stream already holds its words, and that comparison is wrong when the words belong to another read
or another page. The pipeline therefore has to know which read each element came from. Should callers see it too?

## Decision Drivers

* A table is matched only against text that can hold it.
* The serialized result and the bindings do not change for an internal need.
* A public provenance field would have to be exact for every format before it could be promised.

## Considered Options

* An internal, unserialized tag on each element
* A public, serialized provenance field
* No tag: match tables by page alone

## Decision Outcome

Chosen option: "An internal, unserialized tag on each element", because it gives table matching what it needs without
adding a field that every format and binding would have to keep.

* `InternalElement::source` is an `Option<ElementSource>` (`Native`, `Ocr` or `Vlm`), crate-private and skipped by
  serde.
* It is `None` where no step recorded the read: in every non-PDF format, and on PDF elements added after the reads are
  reconciled, such as tables, images and formulas.

### Consequences

* Good, because the public types and serialized results stay as they are.
* Bad, because a caller cannot ask which read produced a piece of text.
* Bad, because two copies of the same words from one read on one page still cannot be told apart.

### Confirmation

* `ElementSource` in `crates/xberg/src/types/internal.rs` is `pub(crate)`, and `InternalElement::source` carries
  `#[serde(skip)]`.
* `may_back_table` in `crates/xberg/src/extractors/pdf/reconcile/representation.rs` and the element source tests of
  `crates/xberg/src/extractors/pdf/reconcile.rs`.

## Pros and Cons of the Options

### An internal, unserialized tag on each element

* Good, because it can change without a breaking release.
* Bad, because it helps only the library itself.

### A public, serialized provenance field

* Good, because callers could weigh or filter text by its read.
* Bad, because it is unset for most formats and would be frozen for all of 2.x.

### No tag: match tables by page alone

* Good, because nothing has to be recorded.
* Bad, because an OCR table and native text of one page, or words elsewhere in the document, cannot be kept apart.

---
status: accepted
date: 2026-12-31
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Group native PDF image placement fields at construction

## Context and Problem Statement

`PdfImage::with_spatial` in `xberg-native-pdf::extractors::images` takes image sample data and three
positional placement inputs. The v2 parameter-list audit (#5803) asks to group related fields at their
owning boundary. The native PDF crate exposes this constructor to Rust callers.

## Considered Options

* Keep the positional constructor and retain a targeted lint exception for the public entry point.
* Replace the three positional arguments with a named PDF image placement value in v2.

## Decision Outcome

Chosen option: "Replace the three positional arguments with a named PDF image placement value in v2",
because callers can name the bounding box, rotation in degrees, and PDF matrix at the construction site.
`PdfImagePlacement` uses the existing native PDF rectangle and matrix representations as described for
geometry boundaries in ADR-0135. The constructor stores the supplied values directly. `with_bbox`
continues to supply zero rotation and the identity matrix when callers provide only bounds.

### Consequences

* Good, because image sample fields and page placement have distinct types at the construction boundary.
* Good, because the stored image fields and their serialized representation remain the same.
* Bad, because existing direct callers of `with_spatial` must update the last three arguments when moving to v2.

### Confirmation

The public Rustdoc example on `PdfImage::with_spatial` in `crates/xberg-native-pdf/src/extractors/images.rs`
checks the input sample data, dimensions, rotation, bounds, and matrix through both constructors.
The [v2 migration guide](https://docs.xberg.io/migration/from-xberg-v1/#direct-users-of-xberg-native-pdf)
shows how to convert the old call.

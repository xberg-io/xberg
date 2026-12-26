---
status: accepted
date: 2026-12-25
decision-makers: ["Na'aman Hirschfeld"]
---

# Type the format summaries and name every other metadata key

## Context and Problem Statement

`Metadata::additional` carried JSON summary blobs for CAD and geospatial formats with no schema, and its other keys were
string literals at each producer. What shape does format-specific metadata have?

## Considered Options

* Typed format metadata for the summaries, named key constants for everything else
* Keep the open map

## Decision Outcome

Chosen option: "Typed format metadata for the summaries, named key constants for everything else", because a summary
has a fixed shape that bindings can expose, while the remaining keys vary by document.

* GeoJSON, DXF, GPX, GML, IFC, STEP, IGES and shapefile summaries are `FormatMetadata` variants. GeoTIFF
  georeferencing is a field of the image metadata. The `*_summary` blobs are no longer written.
* Every other key an extractor writes is a constant in `types/metadata_keys.rs`.

### Consequences

* Good, because the summaries have a schema in every binding and in OpenAPI.
* Bad, because a consumer of the `*_summary` keys has to move to the typed fields.

### Confirmation

`extractors_should_name_every_metadata_key_with_a_constant` in `crates/xberg/src/types/metadata_keys.rs`, and
`rg '_summary"' crates/xberg/src/extractors` finds nothing.

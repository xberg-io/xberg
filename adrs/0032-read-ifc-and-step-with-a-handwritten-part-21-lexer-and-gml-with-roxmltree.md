---
status: accepted
date: 2026-12-19
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
amends: ["0027"]
---

# Read IFC and STEP with a handwritten Part 21 lexer and GML with roxmltree

## Context and Problem Statement

ADR-0027 scoped CAD support to ASCII DXF and left IFC and STEP as "one follow-up decision", noting that `ruststep` and `ifc-rs` are stale or pre-release, and left GML to issue #3721. Which parser reads IFC, STEP and GML, and which CAD formats stay out of scope? (xberg-io/xberg#3721)

## Decision Drivers

* No new native or proprietary dependency; the build works on every target, WebAssembly included.
* Value is text and metadata for search and RAG (names, properties, header), not geometry.
* Untrusted input: file size, instance count, nesting and string length must be bounded, as in ADR-0027.
* GML is XML, and xberg already carries `roxmltree` and a streaming XML extractor with depth and entity limits.

## Considered Options

* A handwritten ISO 10303-21 lexer shared by IFC and STEP; GML through `roxmltree`
* `ruststep` or `ifc-rs` for IFC and STEP
* A schema-driven IFC reader that models the EXPRESS entity hierarchy

## Decision Outcome

Chosen option: "A handwritten ISO 10303-21 lexer shared by IFC and STEP; GML through `roxmltree`", because IFC and STEP use the same Part 21 text encoding, the text-bearing entities are few, and the extractor needs neither the crates' schema models nor geometry.

* `crates/xberg/src/extractors/ifc.rs` lexes and parses Part 21 in one pass: header records, `#id = KEYWORD(...)` instances, strings with `''` and `\X2\` / `\X\` / `\S\` escapes, enumerations, references, typed values and lists. IFC (`.ifc`, `application/x-ifc`) keeps the project, site, building, storey and space names, other element names, units and `IFCPROPERTYSET` / `IFCPROPERTYSINGLEVALUE` pairs with the elements they are attached to. STEP (`.stp`, `.step`, `model/step`) keeps `PRODUCT` names and assembly relations. A file is typed by the `ISO-10303-21;` start, and as IFC when `FILE_SCHEMA` names an `IFC` schema.
* An IFC root entity is recognised by shape (a keyword starting `IFC`, a 22-character first string and a name at the third position), not by a table of the EXPRESS hierarchy, so entities of schemas newer than the reader are still named.
* `crates/xberg/src/extractors/gml.rs` reads GML 2, 3.1 and 3.2 with `roxmltree` after the XML extractor's streaming parse has enforced depth and entity limits; it reports reference systems, the first envelope, feature types and counts, geometry types and a bounded feature table, and keeps the file's text nodes beside the summary as `gpx.rs` does. A document is typed as GML (`application/gml+xml`) when its root is in the GML namespace or is a `FeatureCollection` that binds `gml` to it.
* Bounds: input above `max_content_size` is rejected; 5,000,000 instances are read and the rest counted; 500,000 names, property sets and properties are kept; parameter lists nest to 32 levels with an iterative resynchronisation after a failure; 100,000 values per instance; strings are cut at 4,096 bytes; listings hold 1,000 rows. A malformed instance is skipped with a processing warning and a truncated file keeps what was read.
* Binary DXF is read by the DXF extractor over its existing entity layer, as ADR-0027 planned. IGES, which ADR-0027 deferred as low demand, is read by a handwritten fixed-column reader (`.igs`, `.iges`, `model/iges`) bounded like the DXF reader: entity, record, text and section caps, each ending in a warning.
* Out of scope: DWG, as decided in ADR-0027.

This amends ADR-0027, whose point 3 left IFC and STEP undecided.

### Consequences

* Good, because no dependency is added and the readers build on every target.
* Good, because one lexer serves two formats and bounds are first-class instead of retrofitted.
* Bad, because xberg owns the Part 21 escape handling and the entity attribute positions it reads, and must track schema changes.
* Bad, because geometry, quantities and relationships other than property-set assignment and assemblies are not extracted.
* Bad, because GML geometry coordinates are not listed.

### Confirmation

Tests in `crates/xberg/src/extractors/ifc_tests.rs`, `gml_tests.rs` and `crates/xberg/src/core/mime.rs`:

* An IFC sample yields the header, spatial names, units and a property row per value with its element names; a STEP sample yields products and a resolved assembly relation.
* Every truncation of the samples, arbitrary bytes, a nesting depth past the cap, a string past the cap, instances past the entity cap, an instance past the value budget and malformed instances end in a warning and partial output, never a panic.
* GML: reference system, envelope, feature types and properties, a WFS-style root, a feature listing past its cap, an oversized property, a document with no GML element and nesting past the configured depth.
* MIME detection: `ISO-10303-21;` selects IFC or STEP by schema, the GML namespace selects GML, and GPX, KML, a stylesheet that only declares the `gml` prefix and a foreign namespace keep their type.

## Pros and Cons of the Options

### A handwritten ISO 10303-21 lexer shared by IFC and STEP; GML through `roxmltree`

* Good, because it avoids a dependency tree and mirrors `dxf.rs` and `gpx.rs`.
* Good, because the same bounds apply to both Part 21 formats.
* Bad, because the escape and attribute-position handling is ours to maintain.

### `ruststep` or `ifc-rs`

* Good, because both are permissively licensed.
* Bad, because `ruststep` has no release since 2024-09 and `ifc-rs` is alpha; both model schemas this extractor would not use.
* Bad, because neither is written for instance, nesting or size caps.

### A schema-driven IFC reader

* Good, because it names every entity attribute correctly across schema versions.
* Bad, because it needs the EXPRESS schemas for IFC2X3, IFC4 and IFC4X3, a large generated surface for text extraction.

## More Information

* ADR-0027: `adrs/0027-scope-cad-support-to-handwritten-dxf-text-extraction.md`
* ISO 10303-21 (STEP physical file, "Part 21"); buildingSMART IFC4 `IfcRoot`, `IfcPropertySet`, `IfcRelDefinesByProperties`
* Conventions: `crates/xberg/src/extractors/dxf.rs`, `gpx.rs`

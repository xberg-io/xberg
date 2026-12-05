---
status: proposed
date: 2026-12-05
decision-makers: []
consulted: []
informed: []
---

# Scope CAD support to handwritten DXF text extraction

## Context and Problem Statement

The registry reads no CAD format; `docs-site/src/content/docs/reference/formats.mdx` lists "CAD formats (DWG, DXF, etc.)" as unsupported. Issue #3721 asks which CAD formats xberg can read for text and metadata, starting with DXF, and whether DWG is in scope. Which formats should xberg implement, and should the parsers be a crate or handwritten? (xberg-io/xberg#3721)

## Decision Drivers

* No new native or proprietary dependency; builds with plain `cargo` on every target, WebAssembly included.
* Licences compatible with xberg's distribution (ADR-0024 removed the last copyleft native codec).
* Value is text and metadata for search and RAG (annotations, titles, layers, block attributes), not geometry.
* Untrusted input: entity counts, nesting and file size must be bounded, as in the shapefile and GPX extractors.

## Considered Options

* Handwritten ASCII DXF reader; defer binary DXF, DWG, STEP, IGES and IFC.
* Depend on the `dxf` crate (MIT) for ASCII and binary DXF.
* Add DWG through LibreDWG or the Open Design Alliance SDK.
* Parse STEP/IFC with `ruststep` or `ifc-rs`.

## Decision Outcome

Chosen option: "Handwritten ASCII DXF reader", because the format is a flat stream of group-code and value line pairs, the text-bearing entities are few, and the extractor needs none of the crate's geometry model, so a bounded reader of about 600 lines avoids a dependency tree and mirrors `shapefile.rs` and `gpx.rs`.

Scope, in order:

1. ASCII DXF (`.dxf`, new MIME `image/vnd.dxf`, magic: first non-blank pair is group code `0` with value `SECTION`). Extract text from `TEXT`, `MTEXT` (strip inline formatting codes such as `\P`, `\f...;`, `{}`), `ATTRIB` and `ATTDEF`, `DIMENSION` override text, and `INSERT` block references with their `ATTRIB` values; layer names and per-layer entity counts; entity-type counts; `HEADER` variables (`$ACADVER`, `$INSUNITS`, `$EXTMIN`, `$EXTMAX`) as metadata. Output follows the GPX pattern: a summary, then a bounded table of text entities, with counts reported when listing is capped. Encoding follows `$DWGCODEPAGE` before R2007 (`encoding_rs` is already a dependency) and UTF-8 from AC1021 on.
2. Binary DXF (sentinel `AutoCAD Binary DXF`) as a follow-up in the same extractor, over the same entity model; it is the same group codes with typed binary values, so it reuses the entity layer.
3. IFC and STEP as one follow-up decision: both use the ISO 10303-21 text encoding, so a shared lexer would serve `.ifc` (property sets, names, descriptions) and `.stp`/`.step` (header, product names). Not decided here; `ruststep` (Apache-2.0, `nom` based, last release 2024-09) and `ifc-rs` (MIT, 0.1.0 alpha, 2024) are both stale or pre-release.
4. IGES (`.igs`): fixed 80-column text with a small useful surface (start and global sections, notes). Low demand; defer.
5. DWG: out of scope. SVG already extracts through the XML extractor (`image/svg+xml`).

Bounds: reject input above `SecurityLimits.max_content_size`; cap entities walked (proposal 5,000,000), listed text entities (1,000), text bytes per entity (1,024), layer names (10,000) and `MTEXT` expansion; bound `INSERT` handling to the block table (no recursive expansion, so nested or self-referencing blocks cannot amplify); treat a malformed pair, a missing value line or a non-numeric group code as a `ProcessingWarning` and stop at the last good entity rather than failing the document.

### Consequences

* Good, because no dependency is added and the extractor builds on every target.
* Good, because the bounded reader fits the existing security budget conventions.
* Bad, because xberg owns the group-code table and `MTEXT` unescaping, and must track format variants (R12 to 2018).
* Bad, because DWG, the dominant CAD format, stays unsupported; users must convert to DXF first.
* Bad, because geometry (lengths, areas, coordinates beyond extents) is not extracted.

### Confirmation

Acceptance tests, in `crates/xberg/src/extractors/dxf_tests.rs`, with small fixtures under `fixtures/` and the generated e2e suites:

* A drawing with `TEXT`, `MTEXT` (with `\P` and `\fArial;` codes), `ATTRIB`/`INSERT` and `DIMENSION` yields exactly those strings, unformatted, and the expected layer and entity-type counts.
* `$ACADVER` and `$INSUNITS` appear in metadata; extents become bounds in the GeoJSON order used elsewhere.
* A pre-R2007 file with `$DWGCODEPAGE` `ANSI_1252` decodes accented text correctly.
* Truncated input, a dangling group code, a non-numeric code and CRLF/LF/CR line endings produce a warning and partial output, never a panic.
* A file with more entities than the cap reports the cap and the true count; a block that inserts itself terminates.
* MIME detection: `.dxf` and content sniffing select the DXF type, and a text file starting with `0\nSECTION` is detected without the extension.
* Run the extractor under the existing fuzz or property-test harness for the group-code reader; make the cap test fail by lowering the cap once to prove it fires.

## Pros and Cons of the Options

### Handwritten ASCII DXF reader

* Good, because there is no dependency and the format is trivially tokenised.
* Good, because bounds and warnings are first-class instead of retrofitted.
* Bad, because text extraction quirks (`MTEXT` codes, code pages) are ours to maintain.

### The `dxf` crate

* Good, because it is MIT-licensed, current (0.6.2, 2026-10-03, about 420,000 downloads) and reads ASCII and binary DXF, DXB, with typed entities.
* Bad, because it depends on `image`, `chrono`, `uuid`, `itertools`, `num`, `enum_primitive` and `byteorder`, and builds code-generated entity types from an XML spec; its read path is not written for entity caps or size limits, so bounds would have to wrap it.
* Bad, because it would parse the whole drawing into memory before any cap applies.

### DWG through LibreDWG or the ODA SDK

* Bad, because no maintained pure-Rust DWG reader exists on crates.io (no `dwg` crate).
* Bad, because LibreDWG is GPL-3.0-or-later C, which reintroduces the copyleft native dependency ADR-0024 removed, and every channel would need to build and licence it.
* Bad, because the Open Design Alliance SDK (Teigha/Drawings) is proprietary, membership-licensed and not redistributable in an open-source library; the DWG format itself is Autodesk-controlled and undocumented. The ODA File Converter is a separate proprietary binary and cannot ship with xberg.
* Good, because users with a licence can convert DWG to DXF out of band; documenting that is cheap.

### STEP and IFC with `ruststep` or `ifc-rs`

* Good, because both are permissively licensed.
* Bad, because `ruststep` has no release since 2024-09 and `ifc-rs` is alpha; both model schemas xberg would not use for text extraction.
* Bad, because a Part 21 lexer for names and string attributes is small enough to write; this is the follow-up decision in point 3.

## More Information

* `dxf` crate: <https://crates.io/crates/dxf> (MIT, 0.6.2)
* `ruststep`: <https://crates.io/crates/ruststep> (Apache-2.0, 0.4.0); `ifc-rs`: <https://crates.io/crates/ifc-rs> (MIT, 0.1.0 alpha)
* Conventions: `crates/xberg/src/extractors/gpx.rs`, `shapefile.rs`
* Licence statements for LibreDWG (GPL-3.0-or-later) and the ODA SDK (proprietary membership) are from project documentation and were not re-fetched; confirm before citing in the issue.

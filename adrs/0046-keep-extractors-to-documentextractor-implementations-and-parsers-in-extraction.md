---
status: proposed
date: 2026-12-24
decision-makers: []
consulted: []
informed: []
---

# Keep extractors to DocumentExtractor implementations and parsers in extraction

## Context and Problem Statement

`crates/xberg/src/extractors/` holds the `DocumentExtractor` implementations, and also parsers and helpers that other modules import: `extraction/` imports `extractors::security` for its limits, and one extractor imports parsing functions from another. Where does code belong that is not itself an extractor?

## Decision Drivers

* A parser used by two formats should not make one extractor depend on another.
* `extraction/` should not depend on `extractors/`.
* Moving code is a large, mechanical change that should not ride along with behavior changes.

## Considered Options

* `extractors/` holds only `DocumentExtractor` implementations; parsers and shared helpers go in `extraction/`
* Parsers stay beside the extractor that first needed them

## Decision Outcome

Chosen option: "`extractors/` holds only `DocumentExtractor` implementations; parsers and shared helpers go in `extraction/`", because it gives a single direction of dependency, from `extractors/` to `extraction/`.

The rule applies to new code. Existing code moves in follow-up changes:

* `build_style_map`, `extract_table_cells` and `extract_node_text` in `extractors/odt.rs` move to `extraction/odf/`.
* `extractors::security` moves to `extraction/security`. More than 250 files name that path.
* The SubRip parser in `extractors/srt.rs` and the iCalendar and vCard parsers in `extractors/ical_vcard.rs` move to `extraction/`.

### Consequences

* Good, because a parser can be reused and tested without an extractor.
* Good, because the dependency between the two directories points one way.
* Bad, because the code and the rule disagree until the follow-up moves land.

### Confirmation

Review: a new module under `extractors/` implements `DocumentExtractor` or is a submodule of one that does. After the follow-up moves, `rg "crate::extractors::" crates/xberg/src/extraction` finds nothing but extractor types.

## Pros and Cons of the Options

### `extractors/` holds only `DocumentExtractor` implementations; parsers and shared helpers go in `extraction/`

* Good, because the location of code follows from what it is.
* Bad, because the existing exceptions have to be moved.

### Parsers stay beside the extractor that first needed them

* Good, because nothing has to move.
* Bad, because extractors keep importing each other and `extraction/` keeps importing `extractors/`.

## More Information

* `crates/xberg/src/extractors/odp.rs` imports from `extractors/odt.rs`.

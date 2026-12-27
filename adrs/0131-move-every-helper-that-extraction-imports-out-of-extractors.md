---
status: proposed
date: 2026-12-26
decision-makers: []
consulted: []
informed: []
amends: ["0046"]
---

# Move every helper that extraction imports out of extractors

## Context and Problem Statement

ADR-0046 puts parsers and shared helpers in `extraction/`, lists three follow-up moves and expects that after them
`extraction/` imports only extractor types from `extractors/`. The three moves do not get there: `extraction/` also imports
helper functions that the list leaves out. None of the moves is done.

## Considered Options

* Add the missing helpers to the follow-up list
* Narrow the Confirmation to the three listed moves

## Decision Outcome

Chosen option: "Add the missing helpers to the follow-up list", because the direction of dependency in ADR-0046 does not
hold while any helper stays behind.

Outside test code, these also move to `extraction/`:

* `markdown_utils::markdown_events`, used by `extraction/ocr_markdown.rs`.
* `annotation_utils::adjust_annotations_for_trim`, used by `extraction/ocr_markdown/markers.rs`.
* `excel::warn_external_formulas` and `excel::discard_external_formula_warnings`, used by `extraction/excel.rs`.
* `image::optional_read_failed`, used by `extraction/image_ocr.rs` and its submodules.

`extract_table_cells`, which ADR-0046 lists for `extractors/odt.rs`, is no longer in the crate and needs no move.

The rest of ADR-0046 is unchanged.

### Consequences

* Good, because the Confirmation of ADR-0046 can be met.
* Bad, because the follow-up work is larger than ADR-0046 states.

### Confirmation

After the moves, `rg "extractors::" crates/xberg/src/extraction` finds only extractor types outside test modules and
comments.

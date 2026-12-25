---
status: accepted
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0082"]
---

# Keep the spreadsheet hint reads outside Package

## Context and Problem Statement

ADR-0082 has ZIP-based packages read their parts through `extraction::package::Package`. Two readers still had their
own bounded reads: the embedded objects of OOXML documents, and the spreadsheet parts read beside the workbook parser
for visibility, comments and table headers. Can `Package` serve both without changing what they extract?

## Considered Options

* Move both to `Package`
* Move the embedded objects and keep the spreadsheet hint reads

## Decision Outcome

Chosen option: "Move the embedded objects and keep the spreadsheet hint reads", because `Package` would change what
the hint reads find.

* Embedded objects are read through `Package::capped`. Each is held to `max_embedded_file_bytes`, or to
  `max_archive_size` when that is unset, in place of `max_content_size`, with no total across members. One over the cap
  is left out with a warning, not an error.
* `read_zip_member` in `extraction/excel/final_view.rs` stays. It finds a part ignoring ASCII case and separator style,
  as the workbook parser does, so the hints describe the parts that are parsed. It holds a part to `max_archive_size`,
  or to a tighter bound of its caller, and returns nothing for a part it cannot read, so that the caller goes on without
  the hint.

### Consequences

* Good, because a workbook that extracts today keeps its hidden rows, hidden sheets and table headers.
* Bad, because there are two bounded ZIP readers to keep correct.
* Bad, because a hint part is not held to `max_content_size`.

### Confirmation

* `a_capped_package_holds_each_member_to_its_cap_and_keeps_no_total` in `crates/xberg/src/extraction/package.rs`.
* `a_part_is_found_by_any_case_and_separator_and_left_out_over_the_limit` in
  `crates/xberg/src/extraction/excel/final_view.rs`.

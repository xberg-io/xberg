---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Define how structured results are merged and cited

## Context and Problem Statement

Structured extraction combines the replies of several model calls and can attach to each value the source element that holds it. Neither step had a written contract: which replies are merged, what a merge mode keeps, what happens to a reply of the wrong type, and when a value counts as found in the source.

## Decision Drivers

* A later call fills gaps without replacing what an earlier call found.
* A reply that is rejected or cannot be merged is visible to the caller.
* A citation points at text that holds the value.

## Considered Options

* The later reply wins on merge, and citations compare character positions
* The earlier non-empty value wins on merge, and citations compare runs of words

## Decision Outcome

Chosen option: "The earlier non-empty value wins on merge, and citations compare runs of words", because later calls
often return `null` or blank fields for content they did not see, and character similarity can accept text that does
not hold the value.

Which replies are merged:

* Only replies that pass the schema are merged. When none does, the replies whose only errors are null object members are merged instead, with the nulls kept.
* Every validation error is reported per batch. A merged result with any error is a partial success. When no reply can be merged the outcome is schema-invalid.
* `validate_and_report` also returns every original reply, marked as unvalidated.

Merging the selected replies, by `MergeMode`:

* `ObjectMerge` deep-merges objects in call order. A missing or `null` field takes the later value, arrays concatenate and any other earlier value stays.
* `ArrayConcat` concatenates top-level arrays.
* `ObjectFirst` keeps the first reply that holds a value. `null`, a blank string and a container of only empty values are empty. If all are empty, the first is kept.
* A reply of the wrong JSON type for the mode is reported as that batch's error and left out.

Citations:

* Strings and numbers are matched by words, ignoring case, surrounding punctuation, thousands separators and trailing fraction zeros. Each Han, kana and Thai character is a word of its own.
* An element scores the longest contiguous run of the value's words as a share of all of them. The caller sets the threshold. The highest score wins, then the shortest element, then the first.
* Only strings and numbers are matched. A matched value is `fused`, any other value is `llm` and a `null` is `none`.
* Matching has a fixed work limit. Values reached after it are `llm` and a warning is logged.
* The flat view is the merged input unchanged, and a box is `[x1, y1, x2, y2]`.

### Consequences

* Good, because the result of a merge does not lose earlier values of the merged replies.
* Bad, because a reply that fails the schema contributes nothing when another reply passes, even for the fields it did fill.
* Bad, because a wrong early value cannot be corrected by a later call.
* Bad, because a value that the model rephrased is not cited.
* Bad, because `CitationSource::Extracted` and the `element_metadata` argument of `citations::fuse` are removed, which breaks Rust callers.

### Confirmation

* The merge tests in `crates/xberg/src/engine/structured/schema.rs`, including `object_merge_with_one_invalid_batch`, `blank_required_table_cells_keep_valid_rows_and_report_each_field`, `object_merge_is_deep_and_keeps_the_earlier_value`, `object_first_skips_empty_batches` and `a_batch_of_the_wrong_type_for_the_merge_mode_is_reported`.
* `report_keeps_existing_partial_success_limited_to_whole_valid_batches` in `crates/xberg/src/engine/structured/schema_report_tests.rs`.
* The matching tests in `crates/xberg/src/engine/structured/citations.rs`.

---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0008"]
---

# Isolate the inputs of a batch and cache each on its own

## Context and Problem Statement

The inputs of one batch shared a cancellation flag and one cache entry keyed by all of them in order. One input's
time limit cancelled the others and the caller's token, one failed input kept the whole batch out of the cache, and
a reordered batch missed. What do the inputs of a batch share?

## Considered Options

* One token and one cache entry for the whole batch
* A child token and a cache entry for each input

## Decision Outcome

Chosen option: "A child token and a cache entry for each input", because the inputs of a batch are independent
requests that happen to share a call.

* Each input runs on a child of the caller's token. Cancelling the caller's token cancels every input; an input's
  time limit cancels only its child.
* The timer around an input waits for the extraction's own limit plus the grace for partial results.
* A failed input, a task that fails to join included, is that input's error. Invalid configuration or input options
  still fail the whole call before any input runs. The batch config and every per-input
  override merged over it are validated first.
* In a buffered batch the result cache is looked up and written for each input, in a namespace separate from single extraction, under a
  key without the position of the input.
* An input is published only when its result has no errors. A cache hit still fetches the documents it follows from
  URLs.
* A streaming batch does not use the batch cache for bytes inputs; its local path inputs are cached as in a single
  extraction.
* Inputs still share one operation token, so an observed model change withholds the entries not yet written, not
  those published before it.

### Consequences

* Good, because reordering a batch or adding an input reuses the entries of the others.
* Bad, because an input stuck in work that its time limit does not reach ends up to 10 seconds after the limit.
* Bad, because a batch can be left partly cached.
* Bad, because a caller has to read the errors of a successful call.

### Confirmation

* `a_timed_out_item_leaves_its_sibling_and_the_caller_token_running` in
  `crates/xberg/src/engine/extract_impl/tests.rs`, and `a_batch_task_that_fails_to_join_is_the_error_of_its_item_only`
  in the same file.
* `cancelling_a_child_leaves_its_parent_and_siblings_running` in `crates/xberg/src/cancellation.rs`.
* `a_reordered_batch_is_served_from_the_cache_at_its_new_positions`,
  `a_partly_cached_batch_extracts_only_the_new_input` and
  `a_batch_with_a_per_input_error_caches_only_the_successful_items` in `crates/xberg/src/engine/mod.rs`.

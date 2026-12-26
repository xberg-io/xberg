---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Offload CPU-bound extraction in the registry and check cancellation in the security budget

## Context and Problem Statement

Each built-in extractor decided for itself whether to leave the async worker and when to look at the cancellation
token, so both depended on the document format. ADR-0001 says CPU-bound work runs in `spawn_blocking`. Where are the
two rules applied?

## Considered Options

* Convert each extractor to offload and poll on its own
* One hop in the registry wrapper, with the token carried by `SecurityBudget`

## Decision Outcome

Chosen option: "One hop in the registry wrapper, with the token carried by `SecurityBudget`", because every built-in
extractor is dispatched through the wrapper and its parsers already charge the budget as they go.

* An extractor whose work is synchronous CPU work returns `true` from `is_cpu_bound`. One that offloads its own work
  leaves it `false`.
* The wrapper runs such an extractor on the blocking pool for inputs of at least 64 KiB when the caller is on the
  shared runtime, and inline otherwise.
* The hop carries the cacheability scope (ADR-0008), the document slot and, in OCR builds, the progress sink.
* A `SecurityBudget` given the token fails every charge once it is cancelled. A soft stop does not fail a charge.
* A built-in result for a cancelled token is reported as cancelled, also when the parser swallowed the error.

### Consequences

* Good, because a new extractor gets the hop by declaring one method.
* Bad, because a call into a third-party parser cannot be interrupted, so cancellation takes effect at the next
  charge or when the call returns.
* Bad, because a budget built without the token is not cancellable.
* Bad, because task-local state that the hop does not carry is absent on the blocking thread.

### Confirmation

* `every_built_in_extractor_is_cpu_bound_or_offloads_itself` and
  `a_cpu_bound_extractor_leaves_the_async_worker_only_for_large_inputs` in
  `crates/xberg/src/plugins/registry/extractor/tests.rs`.
* `every_charge_of_a_budget_stops_once_its_token_is_cancelled` in `crates/xberg/src/extractors/security/tests.rs`.

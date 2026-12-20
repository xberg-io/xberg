---
status: proposed
date: 2026-12-15
decision-makers:
  - Xberg maintainers
---

# Expose a bounded single-page PDF render worker entry point

## Context and Problem Statement

A caller that previews one page needs to control source size, raster work, and the number of encoded bytes it accepts. The existing single-page API has no caller-supplied byte budgets. PDF parser allocations and elapsed time also require process-level controls when the input is untrusted.

## Considered Options

* Add an explicit-limits Rust entry point for callers that supervise a render worker.
* Change the existing renderer's contract to apply fixed library-wide limits.
* Reuse the structured extraction rasterizer, which renders all pages needed by the vision call.

## Decision Outcome

Chosen option: "Add an explicit-limits Rust entry point for callers that supervise a render worker", because it renders one exact page and leaves each caller in control of its byte and process budgets.

### Consequences

* Good, because the input length is checked before parsing, the page index before rendering, and the actual PNG length before return.
* Good, because the new API shares the native renderer's checked raster allowance and leaves existing callers' rendering behavior intact.
* Bad, because the calling application still needs an isolated, killable process to limit PDF parser allocations and elapsed time for untrusted input. The output cap applies after encoding.

### Confirmation

The test `bounded_single_page_render_enforces_each_byte_limit_and_page_index` in `crates/xberg/src/pdf/render.rs` exercises a supported PDF, exact output size, and each refusal. A product embedding the entry point must separately qualify process memory limits and forced termination.

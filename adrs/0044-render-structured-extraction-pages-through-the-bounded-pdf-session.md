---
status: accepted
date: 2026-12-25
decision-makers: ["Na'aman Hirschfeld"]
amends: ["0034"]
---

# Render structured-extraction pages through the bounded PDF session

## Context and Problem Statement

The vision rasterizer of structured extraction rendered every page of a PDF with no limit on the page count or on the
total size of the PNGs, and could not be cancelled. ADR-0034 added an open-once session with those admission checks, but
rejected a bulk renderer that accumulates all the PNGs, and its session refuses some damaged page trees that the
rasterizer renders.

## Considered Options

* Render through the bounded session and keep the collecting API, with limits
* Replace the collecting API with a per-page session that the caller drives
* Keep a separate rendering loop and add the limits to it

## Decision Outcome

Chosen option: "Render through the bounded session and keep the collecting API, with limits", because it keeps one
rendering path and one set of per-page checks, and existing callers still receive all pages from one call.

A call has a page limit and a total PNG limit, both with defaults, and fails instead of returning a part of the pages.
Cancellation is checked between pages, and dropping the returned future cancels the rendering. Pages show their crop
box. Pages are counted by the recovering walk, so a damaged page tree still renders. The single-operation parse memo
(`ParsedDocument`) is removed.

### Consequences

* Good, because a long document or a large total output is refused with a typed error.
* Good, because the input is shared with the engine instead of copied.
* Bad, because the collecting API remains, bounded, although ADR-0034 rejected an unbounded bulk renderer.
* Bad, because a PDF with a crop box now renders only the visible area.

### Confirmation

Tests in `crates/xberg/src/engine/structured/rasterize.rs`: `pdf_over_the_page_limit_is_refused`,
`total_png_limit_is_inclusive_and_refuses_the_page_that_exceeds_it`, `cancellation_is_checked_before_each_page`,
`dropping_the_future_cancels_the_running_work`, `pdf_page_shows_only_its_crop_box` and
`pdf_with_a_damaged_page_tree_still_renders`.

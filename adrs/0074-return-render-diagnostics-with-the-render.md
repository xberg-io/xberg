---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0049"]
---

# Return render diagnostics with the render

## Context and Problem Statement

A rasterizer warning, such as a dropped glyph, reached a caller only through a global `tracing` subscriber, message
matching and thread-locals. How does `xberg-native-pdf` report that a render is incomplete?

## Considered Options

* Keep a log capture layer
* Collect typed diagnostics in a call scope and return them
* Report them through a callback

## Decision Outcome

Chosen option: "Collect typed diagnostics in a call scope and return them", because a caller then reads them from
the return value without installing a subscriber.

* `diagnostics::collect` returns the diagnostics of the closure it runs, and `RenderedImage::diagnostics` holds
  those of a page render.
* A diagnostic identical to one of the last 16 is collapsed, and past 1000 entries further ones are counted rather
  than kept, except the first of each kind that reports lost output.
* `diagnostics` joins the modules that ADR-0049 lists as covered by semantic versioning.

### Consequences

* Good, because a rendered image carries the diagnostics of its own render.
* Good, because `tracing` events are still emitted for logs.
* Bad, because every new warning or error site has to use `diag_warn!` or `diag_error!`.
* Bad, because diagnostics raised on a thread the call hands work to are not collected.
* Good, because `xberg` words its `pdf-render` processing warnings from the returned diagnostics, so every caller
  receives them and the functions that captured log events are removed.
* Neutral, because an extraction gathers the warnings of its renders in one place per document, carried with the
  runtime state of ADR-0052, and `PdfRenderSession::render_page_to_png_with_warnings` returns those of one page.

### Confirmation

* The tests in `crates/xberg-native-pdf/src/diagnostics.rs`, among them
  `every_warning_and_error_site_records_a_diagnostic`.
* `crates/xberg/tests/issue_291_dropped_glyph_warning.rs` and `issue_340_pdf_render_warning_drain.rs` read the
  warnings of a render and of an extraction with no subscriber installed.

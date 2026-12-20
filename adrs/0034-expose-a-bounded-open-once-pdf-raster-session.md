---
status: proposed
date: 2026-12-16
decision-makers:
  - Xberg maintainers
amends: ["0033"]
---

# Expose a bounded open-once PDF raster session

## Context and Problem Statement

Callers that need every physical page must avoid reparsing the PDF for each PNG. The bounded
single-page API checks bytes and the native raster working set. A multi-page caller also needs
a document page limit and hard limits on the dimensions of each crop- and rotation-adjusted canvas.

## Considered Options

* Reopen the document for each call to the existing bounded single-page entry point.
* Add a bounded open-once session with caller-owned process and aggregate budgets.
* Add a bulk renderer that accumulates all the PNGs for the caller.

## Decision Outcome

Chosen option: "Add a bounded open-once session with caller-owned process and aggregate budgets", because
it rejects an oversized page census before raster work and lets callers stage each admitted PNG individually.
The session honors the PDF crop box and rotation. The native renderer checks the actual canvas at the
admitted DPI before allocation, then the Rust entry point checks the encoded length before return.

### Consequences

* Good, because callers bound input and page count at open and reuse the native per-page working-set guard.
* Good, because existing renderers keep their geometry and call contracts.
* Bad, because the caller still needs an isolated, killable process for untrusted PDFs and must enforce memory,
  deadline, cancellation, concurrency and aggregate output limits there.

### Confirmation

`bounded_pdf_session_checks_page_count_and_actual_canvas` exercises two physical pages, the inclusive page
and canvas bounds, crop and rotation, an invalid PDF, out-of-range indices and both geometry refusals.
Installed worker deadline and memory enforcement are qualified by the caller.

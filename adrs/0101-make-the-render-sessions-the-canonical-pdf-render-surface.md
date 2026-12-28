---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0034"]
---

# Make the render sessions the canonical PDF render surface

## Context and Problem Statement

The crate renders PDF pages through two sessions and through free functions. A free function parses the
document on every call, an out-of-range page was a parsing error although the document had parsed, and
the default resolution was a literal at each render site. Which surface do callers build on?

## Decision Drivers

* A caller that renders many pages parses the document once.
* The same mistake gives the same error kind on every render path.
* The free functions stay, since language bindings call them.

## Considered Options

* The two sessions are canonical and the free functions are wrappers over a session
* Remove the free functions
* Keep both surfaces independent

## Decision Outcome

Chosen option: "The two sessions are canonical and the free functions are wrappers over a session", because
it gives one implementation and keeps the calls that bindings expose.

`PdfRenderSession` and `BoundedPdfRenderSession` are the canonical render surface. The resolution of a
render that names none is `DEFAULT_RENDER_DPI`. A page index past the last page is `XbergError::Validation`.

### Consequences

* Good, because a change to rendering is made in one place.
* Good, because a caller can tell a wrong page index from a damaged document.
* Bad, because a caller that matched `XbergError::Parsing` for an out-of-range page has to match
  `XbergError::Validation`.
* Bad, because a loop over a free function still parses the document on each call.

### Confirmation

`a_render_session_parses_the_document_once_for_all_its_pages` and
`a_page_index_past_the_last_page_is_a_validation_error_on_every_render_path` in
`crates/xberg/src/pdf/render.rs`.

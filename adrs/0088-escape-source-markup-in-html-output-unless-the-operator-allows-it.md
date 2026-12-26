---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Escape source markup in HTML output unless the operator allows it

## Context and Problem Statement

A raw block holds markup taken from the source document. HTML output is what a browser executes, while Markdown and
Djot are source formats in which raw markup is part of the text. Extraction input is untrusted. What do the
renderers write?

## Considered Options

* Pass raw blocks through and leave sanitising to consumers
* Sanitise source HTML with an allowlist
* Escape in HTML output by default, with an operator-owned opt-in

## Decision Outcome

Chosen option: "Escape in HTML output by default, with an operator-owned opt-in", because the safe output is then
the default without xberg maintaining a sanitiser.

* HTML output writes a raw block as markup only when the pipeline generated it as a page marker, or when it declares
  itself HTML and `allow_raw_html` is set. Request configs may not set that flag.
* Markdown and Djot output keep raw blocks as written.

### Consequences

* Good, because HTML output does not carry markup from a document unless the operator asks for it.
* Bad, because a caller that converts Markdown or Djot output to HTML has to sanitise that step.

### Confirmation

* `html_output_escapes_source_markup_by_default` in `crates/xberg/src/rendering/html.rs`.
* `should_reserve_raw_html_output_to_the_operator` in `crates/xberg/src/core/config/request_security/tests.rs`.
* `test_render_djot_raw_block` in `crates/xberg/src/rendering/djot/tests.rs`.

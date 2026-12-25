---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Resolve output formats through one renderer registry

## Context and Problem Statement

Built-in formats were rendered inline and only custom names went through the renderer registry. Behaviour was keyed
on renderer names, and an unknown name silently produced plain text. Who renders a format?

## Considered Options

* Keep two dispatch paths
* Dispatch every format through the registry
* Resolve custom and replaced formats through the registry by name

## Decision Outcome

Chosen option: "Resolve custom and replaced formats through the registry by name", because a name then means one
renderer and an unknown one is an error, while the built-in paths keep handling paging, observers and the reuse of
pre-rendered content.

* The built-in variants (Markdown, Djot, HTML, JSON, DocTags) keep their inline rendering paths and use the registry
  only when a public renderer has replaced the built-in one under that name. Plain output does not consult the
  registry.
* Built-in behaviour is declared by crate-private renderer methods, not inferred from the name.
* An unregistered custom name is a validation error when extraction starts, not when a config is loaded or
  validated, so a renderer may be registered after loading. A renderer that fails at run time still falls back to
  plain text with a warning.

### Consequences

* Good, because a misspelled format fails instead of returning plain text.
* Good, because a renderer can replace a built-in format.
* Bad, because a custom renderer has to be registered before extraction starts.
* Bad, because a built-in format has its own rendering path beside the registered renderer.

### Confirmation

* `an_output_format_name_with_no_renderer_is_rejected_at_extraction_not_by_validate` in
  `crates/xberg/src/core/config/extraction/core.rs`.
* `a_renderer_registered_under_a_built_in_name_serves_that_format` and
  `built_in_output_formats_give_the_bytes_of_their_rendering_functions` in
  `crates/xberg/src/extraction/derive/tests_extraction_result.rs`.

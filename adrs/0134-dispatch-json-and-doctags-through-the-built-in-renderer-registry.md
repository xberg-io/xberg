---
status: accepted
date: 2026-12-27
decision-makers: []
consulted: []
informed: []
amends: ["0087"]
---

# Dispatch JSON and DocTags through the built-in renderer registry

## Context and Problem Statement

ADR 0087 retains built-in rendering paths so extraction can prepare page content, record source spans, and reuse
supplied content. JSON and DocTags can use the registered rendering functions once extraction has prepared their input.
How should extraction invoke those two renderers?

## Considered Options

* Call the JSON and DocTags rendering functions directly from extraction.
* Invoke both formats through the immutable built-in renderer registry.

## Decision Outcome

Chosen option: "Invoke both formats through the immutable built-in renderer registry", because extraction and the
registry can use the same dispatch for these formats. Extraction continues to reuse matching supplied content and to
omit picture records from the built-in JSON rendering. Public renderer replacements continue to take precedence and
receive the same input they received before.

### Consequences

* Registry-based and extraction-based rendering select the same built-in implementations.
* Extraction retains responsibility for preparation and page content. Markdown, Djot, and HTML continue to use their
  existing paths, which receive page and source-map callbacks.

### Confirmation

`json_and_doctags_keep_matching_supplied_content` and `built_in_json_and_doctags_survive_removal_from_the_registry`
in `crates/xberg/src/extraction/derive/tests_extraction_result.rs` cover the proposed behavior.

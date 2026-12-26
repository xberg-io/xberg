---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep one HTML renderer and make styling a wrapper

## Context and Problem Statement

`html_output` swapped in a second renderer that walked the element tree itself. The two disagreed on tables, images
and annotations, and a failure of the styled one fell back silently. How is styled HTML produced?

## Considered Options

* One comrak renderer, with styling adding classes, a wrapper and CSS
* Two renderers tested against each other

## Decision Outcome

Chosen option: "One comrak renderer, with styling adding classes, a wrapper and CSS", because the two outputs can
then differ only in what styling adds.

* Styling adds the `class_prefix` classes to the tags of the comrak body, wraps it and embeds the CSS.
* Source markup is escaped as ADR-0088 sets out, and the stylesheet and class prefix are validated.
* `StyledHtmlRenderer` is private; callers set `ExtractionConfig::html_output`.
* `kb-page-break`, `kb-list-marker`, `kb-group`, `kb-comment-ref`, `data-slide` and `data-page` are no longer
  emitted. Footnote ids are `fn-<number>`.

### Consequences

* Good, because tables, images and annotations are the same with and without styling.
* Bad, because styled output references images by name instead of inline data.
* Bad, because some 1.x class hooks are dropped or move to another tag, which the styling contract allows in a major
  version.
* Bad, because `xberg::StyledHtmlRenderer` is no longer exported.
* Bad, because hooks move: `kb-slide` to the `<hr>` that starts a slide; `kb-figure`, `kb-figcaption`, `kb-metadata`,
  `kb-dt` and `kb-dd` to `<p>` (`kb-metadata` to each one); `kb-formula` to `<span>`; `kb-admonition` to `<div>` or
  `<blockquote>`; `kb-footnote`, `kb-comment` and `kb-citation` to `<li>`.
* Bad, because footnote ids change from `fn-<source anchor>` to `fn-<number>`.

### Confirmation

* `a_column_span_gives_the_same_table_with_and_without_styling` and
  `document_annotations_are_listed_with_and_without_styling` in `crates/xberg/src/rendering/html_styled/tests.rs`,
  and `definition_metadata_citation_and_comment_elements_take_their_classes` in the same file.

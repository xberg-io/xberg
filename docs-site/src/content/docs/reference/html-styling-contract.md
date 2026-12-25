---
title: "HTML Styling Contract"
---

This document defines the stability guarantees for Xberg's styled HTML output.

## Stability Guarantee

All CSS class names emitted by the styled HTML renderer (prefixed by the configured `class_prefix`, default `kb-`) and all CSS custom properties (`--kb-*`) are **stable across minor versions**.

Breaking changes to class names or custom properties will only occur in major version bumps and will be documented in the changelog.

## What Styling Changes

Styled and unstyled HTML come from the same renderer. Styling adds the classes, wraps the body in `<div class="kb-doc"><main class="kb-content">` and adds the `<style>` block. The tags, table spans, image references and annotation list are the same in both.

- Images are references such as `image_0.png`, not inline data URIs. Enable image extraction to receive the image bytes. `xberg batch` output names them per document, such as `doc1_image_0.png`.
- A table has a header row only when the source declares one.
- A formula is `<span data-math-style="display">` holding the TeX without `$$` delimiters.
- A footnote is an `<li class="kb-li kb-footnote">` in a list at the end of the document.

## Removed in 2.0

These classes moved to another element:

| Class                     | 1.x            | 2.0                                  |
| ------------------------- | -------------- | ------------------------------------ |
| `kb-figcaption`           | `<figcaption>` | `<p>`                                |
| `kb-figure`               | `<figure>`     | `<p>`                                |
| `kb-slide`                | `<section>`    | the `<hr>` that starts a slide       |
| `kb-formula` (+`kb-math`) | `<div>`        | `<span>`                             |
| `kb-admonition`           | `<aside>`      | `<div>` or `<blockquote>`            |
| `kb-footnote`             | `<aside>`      | `<li>`                               |
| `kb-comment`              | `<aside>`      | `<li>`                               |
| `kb-citation`             | `<cite>`       | `<li>`                               |
| `kb-dt`, `kb-dd`          | `<dt>`, `<dd>` | `<p>`                                |

A footnote's anchor id changed from `fn-<source anchor>` to `fn-<number>`, and references link to the new id.

In 1.x, citations and comments were written where they occurred. They are now items of the footnote list at the end of the document.

The text of a definition description now starts with `: `.

These are no longer emitted: `kb-page-break`, `kb-list-marker`, `kb-group`, `kb-comment-ref` (comment references are not written), `kb-metadata` as a `<dl>` (it is now on each `<p>` of a metadata block), and the `data-slide` and `data-page` attributes. A source list label such as `(a)` is plain text.

## CSS Custom Properties

All built-in themes define the following CSS custom properties on `:root`:

| Property                 | Default (default theme)   | Description            |
| ------------------------ | ------------------------- | ---------------------- |
| `--kb-font-family`       | `system-ui, sans-serif`   | Body font stack        |
| `--kb-mono-font-family`  | `ui-monospace, monospace` | Code font stack        |
| `--kb-text-color`        | `#1a1a1a`                 | Body text colour       |
| `--kb-bg-color`          | `#ffffff`                 | Background colour      |
| `--kb-heading-color`     | `#111111`                 | Heading colour         |
| `--kb-link-color`        | `#0066cc`                 | Link colour            |
| `--kb-link-hover-color`  | `#004499`                 | Link hover colour      |
| `--kb-code-bg`           | `#f5f5f5`                 | Code block background  |
| `--kb-code-color`        | `#c7254e`                 | Inline code colour     |
| `--kb-border-color`      | `#e0e0e0`                 | General border colour  |
| `--kb-table-border`      | `#cccccc`                 | Table border colour    |
| `--kb-blockquote-border` | `#0066cc`                 | Blockquote left border |
| `--kb-max-width`         | `72ch`                    | Content max width      |
| `--kb-line-height`       | `1.6`                     | Body line height       |

## Class Names

See the [HTML Output guide](/guides/html-output/#class-reference) for the complete class reference.

## Versioning

- **Minor versions** (for example, 4.8 → 4.9): Classes and custom properties are additive only. No removals or renames.
- **Major versions** (for example, 4.x → 5.x): May remove or rename classes. All changes documented in migration guide.
- **Theme CSS**: Visual appearance (colours, spacing, fonts) may change in minor versions. Only structural class names are covered by the stability guarantee.

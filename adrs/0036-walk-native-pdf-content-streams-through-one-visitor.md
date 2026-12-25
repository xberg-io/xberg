---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Walk native PDF content streams through one visitor

## Context and Problem Statement

`xberg-native-pdf` interprets page and Form content streams in many places, each with its own
`q`/`Q` handling, Form recursion and caps:

* text: `extractors/text/operators.rs`, `extractors/text/marked_content.rs`, the Form recursion, caps
  and save/restore of `extractors/text/xobjects.rs`, and the stream loop in `extractors/text/run.rs`;
* page reads under `document/`: `picture_text.rs`, `painted.rs`, `paths.rs`, `invisible_text.rs`,
  `images.rs`, `image_placements.rs`, `small_text_probe.rs`, `pagination_separators.rs`,
  `tables/body_paint.rs`, `tables/source_ownership/visible_paint.rs` and the walk in
  `extract_api.rs`;
* rendering: `page_renderer.rs` with its `q`/`Q` handling in `page_renderer_ops_scope.rs` and its
  `Do` handling in `page_renderer_ops_xobject.rs`, the
  Type 3 glyph procedures in `page_renderer_type3.rs`, `separation_renderer.rs` (painting and the
  ink scan), and the paint analyses in `knockout.rs` and `raster_budget.rs`.

There are two graphics-state stack types (`GraphicsStateStack` and `PathGraphicsStateStack`) besides
the ad hoc stacks of single walkers, and the deepest Form nesting followed ranges from 4 to 100. A
change to save/restore, Form entry or a budget has to be made at every site, and a site that is
missed reads the same page differently from the others. How should content streams be walked?

## Decision Drivers

* One definition of the graphics state, Form recursion and budgets for every read of a page.
* A new walker gets the depth, operator and interrupt limits without writing them.
* Extraction and rendering output does not change while walkers move.
* The text-only, paths-only, images-only and streaming parse modes keep their speed.

## Considered Options

* One driver that walks the stream and calls a `ContentVisitor`.
* Keep the separate walkers and share helper functions between them.

## Decision Outcome

Chosen option: "One driver that walks the stream and calls a `ContentVisitor`", because it is the
only option in which a walker cannot omit or redefine the state stack, Form recursion or budgets.

The visitor has this shape; the Form hooks receive the Form being painted:

```rust
trait ContentVisitor {
    fn operator(&mut self, state: &GraphicsState, op: &Operator) -> Result<Flow>;
    fn enter_form(..) -> Result<Flow>;
    fn leave_form(..);
}
```

The driver owns the `q`/`Q` stack, Form recursion and its depth, and the operator and interrupt
budget. Walkers only observe or paint. The driver can still parse in the filtered and streaming
modes, as each walker needs.

Walkers move one at a time, each step leaving the output of the crate tests byte-identical:
`picture_text`, `painted`, `paths`, `invisible_text`, the other `document/` reads (including the
`visible_paint` table audit, which keeps its stricter limits and rejects what it does not
recognise), the text extractor, then the renderers. Resource-dictionary scans such as `resources_may_blend_non_finite`
read no content stream and stay as they are.

### Consequences

* Good, because state, recursion and budget fixes are made once.
* Good, because every walk follows Forms to the same depth.
* Bad, because the driver must serve both cheap scans and painting, so it carries state some
  visitors never read.
* Bad, because the migration rewrites content-stream code across the crate, and until it finishes
  both forms exist.

### Confirmation

Once the migration is complete,
`rg '\b(SaveState|RestoreState)\b|\bDo \{|state_stack\.(save|restore)\(|\bprocess_xobject\b' crates/xberg-native-pdf/src`
shows, outside tests, comments and the parser and operator definitions, the driver and the arms of
visitors that the driver calls; no match belongs to a loop with its own `q`/`Q` stack or Form
recursion. The pattern also finds walkers that glob-import `Operator`, and the text extractor's Form
entry, which names neither operator. `content/graphics_state.rs`, which defines the stack, has no
match.

## Pros and Cons of the Options

### One driver that walks the stream and calls a `ContentVisitor`

* Good, because limits and state handling cannot differ between walkers.
* Bad, because it is a large migration.

### Keep the separate walkers and share helper functions

* Good, because it changes little code at once.
* Bad, because each walker still decides whether to call a helper, so they can drift apart again.

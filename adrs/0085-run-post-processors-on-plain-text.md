---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Run post-processors on plain text

## Context and Problem Statement

The requested output format is rendered before post-processors run and replaces `content` after the last one.
Processors written in a binding language cannot see the rendering, so one that edits `content` leaves a rendering
that no longer matches the text.

## Considered Options

* Processors operate on plain text, and a stale rendering is dropped and flagged
* Render again from the edited text
* Expose the rendering to binding processors

## Decision Outcome

Chosen option: "Processors operate on plain text, and a stale rendering is dropped and flagged", because the element
structure no longer corresponds to edited text, and two surfaces would have to be kept consistent by every
processor.

* If a processor edits `content` without updating the rendering, the result holds the edited plain text,
  `metadata.output_format` reads `plain`, `output_format_downgraded` is true and an `output_format` warning gives
  the cause.
* The same flag covers every other path that cannot return the requested format.
* The built-in redaction processor keeps a rendering only where it can redact it safely. HTML is rebuilt from the
  redacted plain text without the original formatting, a Djot rendering is discarded and the result is flagged, and an
  HTML or Djot rendering whose origin it cannot verify fails the processor.

### Consequences

* Good, because a result never carries a rendering that disagrees with its text.
* Good, because a caller detects a lost format without parsing warnings.
* Bad, because with a rendered default format, a processor that edits `content` downgrades every document it edits.

### Confirmation

* `should_mark_the_result_downgraded_when_a_post_processor_edits_the_text` and
  `should_not_mark_the_result_downgraded_when_the_rendering_is_kept` in `crates/xberg/src/core/pipeline/tests.rs`.
* `every_segment_keeps_the_downgraded_output_format_flag` in `crates/xberg/src/core/split.rs`.

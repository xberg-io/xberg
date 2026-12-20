---
title: "Architecture Decisions"
---

xberg records its lasting decisions as MADR architecture decision records in
[`adrs/`](https://github.com/xberg-io/xberg/tree/main/adrs), checked by
[adrlint](https://github.com/Goldziher/adrlint). An accepted record is not edited: a later decision supersedes or
amends it. Organization-wide decisions live in the
[org decision log](https://github.com/xberg-io/agent-conventions/blob/main/docs/adr-index.md) and are cited, not
repeated, here. This index sits outside `adrs/` because adrlint lints every Markdown file in the log; add a row in the
same change as a new record.

| ADR | Title | Status | Date |
|-----|-------|--------|------|
| [0000](https://github.com/xberg-io/xberg/blob/main/adrs/0000-record-architecture-decisions.md) | Record architecture decisions | accepted | 2026-10-30 |
| [0001](https://github.com/xberg-io/xberg/blob/main/adrs/0001-synchronous-extraction-paths-on-wasm.md) | Synchronous extraction paths on WASM | accepted | 2025-12-13 |
| [0002](https://github.com/xberg-io/xberg/blob/main/adrs/0002-pure-rust-native-pdf-engine-by-default.md) | Pure-Rust native PDF engine by default | accepted | 2026-08-19 |
| [0003](https://github.com/xberg-io/xberg/blob/main/adrs/0003-java-on-panama-ffm-jni-only-for-kotlin-android.md) | Java on Panama FFM, JNI only for Kotlin Android | accepted | 2026-05-15 |
| [0004](https://github.com/xberg-io/xberg/blob/main/adrs/0004-rust-only-engine-seams-for-the-enterprise-boundary.md) | Rust-only engine seams for the enterprise boundary | accepted | 2026-06-29 |
| [0005](https://github.com/xberg-io/xberg/blob/main/adrs/0005-engine-neutral-inference-seam-over-ort-and-tract.md) | Engine-neutral inference seam over ORT and tract | accepted | 2026-07-19 |
| [0006](https://github.com/xberg-io/xberg/blob/main/adrs/0006-bundle-regular-and-bold-latin-fallback-faces-on-all-targets.md) | Bundle regular and bold Latin fallback faces on all targets | accepted | 2026-11-05 |
| [0007](https://github.com/xberg-io/xberg/blob/main/adrs/0007-qualify-windows-wheels-in-isolated-userspace-without-global-vc-runtime.md) | Qualify Windows wheels in isolated userspace without global VC runtime | accepted | 2026-11-05 |
| [0008](https://github.com/xberg-io/xberg/blob/main/adrs/0008-scope-cacheability-to-one-extraction-operation.md) | Scope cacheability to one extraction operation | accepted | 2026-11-05 |
| [0009](https://github.com/xberg-io/xberg/blob/main/adrs/0009-preserve-certified-painted-pdf-cells-when-text-has-decorative-paint.md) | Preserve certified painted PDF cells when text has decorative paint | accepted | 2026-11-05 |
| [0010](https://github.com/xberg-io/xberg/blob/main/adrs/0010-reuse-immutable-windows-wheels-for-isolated-qualification.md) | Reuse immutable Windows wheels for isolated qualification | accepted | 2026-11-05 |
| [0011](https://github.com/xberg-io/xberg/blob/main/adrs/0011-carry-per-input-pdf-layout-options-in-an-additive-batch-input.md) | Carry per-input PDF layout options in an additive batch input | accepted | 2026-11-05 |
| [0012](https://github.com/xberg-io/xberg/blob/main/adrs/0012-expose-source-proven-pdf-layout-text-through-an-opt-in-rust-result.md) | Expose source-proven PDF layout text through an opt-in Rust result | accepted | 2026-11-05 |
| [0013](https://github.com/xberg-io/xberg/blob/main/adrs/0013-scope-pdf-image-placement-evidence-to-one-extraction.md) | Scope PDF image placement evidence to one extraction | accepted | 2026-11-06 |
| [0014](https://github.com/xberg-io/xberg/blob/main/adrs/0014-gate-khmer-numeric-recovery-on-locally-provisioned-models.md) | Gate Khmer numeric recovery on locally provisioned models | accepted | 2026-11-10 |
| [0015](https://github.com/xberg-io/xberg/blob/main/adrs/0015-publish-the-encoder-enabled-elixir-nif-under-gpl-3-0-or-later.md) | Publish the encoder-enabled Elixir NIF under GPL-3.0-or-later with a written source offer | superseded by ADR-0024 | 2026-11-21 |
| [0016](https://github.com/xberg-io/xberg/blob/main/adrs/0016-link-the-windows-libheif-decoders-dynamically-to-meet-lgpl-3-0.md) | Link the Windows libheif decoders dynamically to meet LGPL-3.0 | superseded by ADR-0024 | 2026-11-21 |
| [0024](https://github.com/xberg-io/xberg/blob/main/adrs/0024-decode-heif-heic-and-avif-with-the-pure-rust-heifer-crate.md) | Decode HEIF, HEIC and AVIF with the pure-Rust heifer crate | accepted | 2026-12-01 |
| [0026](https://github.com/xberg-io/xberg/blob/main/adrs/0026-detect-national-identifiers-with-generic-pii-categories-and-clean-room.md) | Detect national identifiers with generic PII categories and clean-room validators | accepted | 2026-12-04 |
| [0028](https://github.com/xberg-io/xberg/blob/main/adrs/0028-recognize-full-page-handwriting-by-segmenting-lines-for-a-line-recognizer.md) | Recognize full-page handwriting by segmenting lines for a line recognizer | proposed | 2026-12-05 |
| [0030](https://github.com/xberg-io/xberg/blob/main/adrs/0030-let-pushes-add-corpus-findings-and-nightly-reports-reconcile-them.md) | Let pushes add corpus findings and nightly reports reconcile them | accepted | 2026-12-17 |
| [0031](https://github.com/xberg-io/xberg/blob/main/adrs/0031-support-a-named-list-of-rust-paths-outside-the-crate-root.md) | Support a named list of Rust paths outside the crate root | proposed | 2026-12-16 |
| [0032](https://github.com/xberg-io/xberg/blob/main/adrs/0032-read-ifc-and-step-with-a-handwritten-part-21-lexer-and-gml-with-roxmltree.md) | Read IFC and STEP with a handwritten Part 21 lexer and GML with roxmltree | proposed | 2026-12-19 |

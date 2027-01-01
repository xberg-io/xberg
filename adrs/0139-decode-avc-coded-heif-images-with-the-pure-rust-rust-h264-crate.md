---
status: accepted
amends: ["0024"]
date: 2026-12-31
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Decode AVC-coded HEIF images with the pure-Rust rust_h264 crate

## Context and Problem Statement

Xberg lists `.avcs`, the AVC (H.264) image sequence, but heifer (ADR-0024) decodes only HEVC, AV1 and uncompressed
items, so every such file failed. How should Xberg decode the `avc1` primary items of HEIF files? (xberg-io/xberg#5851)

[ADR-0024](0024-decode-heif-heic-and-avif-with-the-pure-rust-heifer-crate.md) excludes new unsafe code reachable from
untrusted HEIF input. This decision amends only that constraint for the precise dependency and path below.

## Decision Drivers

* No native codec library, as ADR-0024 decided for the other HEIF codecs.
* Monochrome (4:0:0) pictures: `heif-enc` writes them for a grey-scale page.
* Enforce `SecurityLimits` against the coded size and charged live decode storage before allocation.
* Bound decode work using an audited interface that the caller can configure.
* Builds on every target of the `heic` feature, WebAssembly included.

## Considered Options

* `rust_h264`
* `rusty_h264-decoder`
* `oxideav-h264`
* Remove `.avcs` from the format list

## Decision Outcome

Chosen option: "`rust_h264` progressive IDR decoding for primary AVC image items", because it supports
monochrome, 4:2:0 and 4:2:2 at 8 and 10 bits without native linking and exposes caller-supplied admission limits.

The exception applies to [`xberg-rust-h264` 0.6.1](https://crates.io/crates/xberg-rust-h264/0.6.1),
imported as `rust_h264`, in `extraction/heif/avc.rs`, where heifer's container parser selects a primary `avc1` item.
The registry package must match the decoder source at reviewed fork revision
[`5295a65695b89005c3881ea4407ed9bc3be0a806`](https://github.com/xberg-io/rust_h264/commit/5295a65695b89005c3881ea4407ed9bc3be0a806).
This path serves extraction and image conversion. A pin change, new decoder feature, or use outside primary AVC items
in HEIF requires fresh approval and qualification.

Only a single progressive, intra-coded IDR picture is admitted. Xberg uses `max_iterations` for the decoder's
macroblock visits. It reserves bytes for the encoded file, retained properties, any concatenated item, AVCC inputs and
the separately parsed SPS metadata before handing the remainder of `max_content_size` to the decoder's tracked picture
storage. A separate coded-size check covers the later plane-to-RGBA conversion and transforms.

The decoder measures requested storage at specific allocation boundaries and counts macroblock visits and admitted
NAL input. Allocator overhead, the initial container parse, other internal allocations and other decoder work remain
outside this accounting.

### Consequences

* Good, because the dependency adds no native codec library or per-platform native linking.
* Bad, because this exception depends on a pinned fork and target qualification.
* Bad, because the crate has `unsafe` code in its shared picture planes and its SIMD motion compensation.
* Bad, because non-IDR and interlaced pictures, PQ and HLG, and alpha items are outside the admitted profile. Wide-gamut colours are not converted to sRGB.

### Confirmation

Use the monochrome and 4:2:0 fixtures in `crates/xberg/tests/fixtures/heif_sequence/`. Verify decoded dimensions, both
lines and blank margins, and the 4:2:0 reference pixel tolerance. Verify lossless PNG re-encoding of the decoded
pixels. In `extraction/heif/avc/tests.rs`, use `the_decoder_receives_only_storage_left_after_callers_buffers` to check
the exact combined charge and typed refusal one byte below it. Use
`ordinary_avc_sequences_obey_the_macroblock_work_limit` for the separate work refusal. Keep the coded-dimension,
metadata, transform and decoder-audit controls.

The [strict current native run](https://github.com/xberg-io/xberg/actions/runs/53197864171) passed all 11 named
controls on product commit `d9cbe03bfd3d01236b0306d8a004d8fe8833c269`, tree `d4ba62563d830fdc206b97803d1415ce1afdbf8e`.
It confirmed the registry checksum and the compiled source against the archive from
[release `d8fd3f78`](https://github.com/xberg-io/rust_h264/commit/d8fd3f78bb710539b0fd1524026851c93333b882).

The [earlier registry qualification](https://github.com/xberg-io/xberg/actions/runs/53191930592) on product
`b721f67fcba3ba9ebaa60446c790bc57bde450f8` confirmed forced Tesseract OCR of both pinned sequences, line order on the
pinned corpus sample, all nine release-shaped Rust packages, and the declared HEIF WebAssembly build. Those results
cover that earlier profile and source. The strict current native run supplies the geometry, resource-limit and
image-encoding evidence for the revised source.

## Pros and Cons of the Options

### rusty_h264-decoder

* Good, because it has no `unsafe` code without its `asm` feature.
* Bad, because it refuses monochrome pictures.

### oxideav-h264

* Good, because the decoder source has no `unsafe` code and supports monochrome.
* Bad, because the stable decoder requires `oxideav-core` and does not expose a caller-configured resource budget.
  Its coded-size inspection and strict error receipt use unstable APIs.

### Remove `.avcs` from the format list

* Good, because it adds no dependency.
* Bad, because Xberg stops accepting a format it advertises.

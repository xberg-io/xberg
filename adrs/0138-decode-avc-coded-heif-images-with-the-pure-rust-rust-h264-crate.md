---
status: proposed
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
untrusted HEIF input. This proposal amends only that constraint for the precise dependency and path below.

## Decision Drivers

* No native codec library, as ADR-0024 decided for the other HEIF codecs.
* Monochrome (4:0:0) pictures: `heif-enc` writes them for a grey-scale page.
* Enforce `SecurityLimits` against the coded size and total live decode memory before allocation.
* Bound decode work using an audited interface that the caller can configure.
* Builds on every target of the `heic` feature, WebAssembly included.

## Considered Options

* `rust_h264`
* `rusty_h264-decoder`
* `oxideav-h264`
* Remove `.avcs` from the format list

## Decision Outcome

Chosen option: "`rust_h264` 0.6.1 for primary AVC image items", because it supports monochrome, 4:2:0 and 4:2:2 at
8 and 10 bits through a public API, has no enabled dependencies of its own, and reads the coded dimensions before pixel
decode.

The proposed exception applies to exactly `rust_h264` 0.6.1 in `extraction/heif/avc.rs`, where heifer's container parser
selects a primary `avc1` item. The same path serves display and image conversion. A dependency version change, a new
decoder feature, or use outside primary AVC items in HEIF requires fresh approval and qualification.

The record stays proposed until an audited upstream API can enforce memory and work limits during decoding, and the
checks below pass through Xberg on that exact version. If an upstream change requires a different version, revise this
proposal and the exact pin before qualifying it. The coded-size checks in the candidate do not establish an aggregate
memory or work bound.

### Consequences

* Good, because the dependency adds no native codec library or per-platform native linking.
* Bad, because integrating the decoder depends on an upstream resource-limit interface and target qualification.
* Bad, because the crate has `unsafe` code in its shared picture planes and its SIMD motion compensation.
* Bad, because PQ and HLG pictures are refused, wide-gamut colours are not converted to sRGB, and alpha items are ignored.

### Confirmation

Use the monochrome and 4:2:0 fixtures in `crates/xberg/tests/fixtures/heif_sequence/` through the public extraction route.
With normal limits, verify that each primary picture decodes, the 4:2:0 pixels match the reference within the existing
tolerance, and the CLI OCR retains both lines. With low limits, require a typed refusal at the decoder's memory and
work boundaries. Include a limit that each individual buffer fits but their peak live total exceeds. Count encoded
payload, coded planes, temporary and retained buffers in the same peak. Verify coded-dimension admission before
allocation and keep the existing damaged-input and transform controls in `extraction/heif/avc/tests.rs`.

Qualify the exact dependency and Xberg feature graph on the supported `heic` targets, including the product
WebAssembly build. Record the upstream interface and actual run evidence before changing the status to accepted.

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

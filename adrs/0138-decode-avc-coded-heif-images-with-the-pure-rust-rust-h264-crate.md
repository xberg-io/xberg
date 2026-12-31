---
status: proposed
date: 2026-12-31
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Decode AVC-coded HEIF images with the pure-Rust rust_h264 crate

## Context and Problem Statement

Xberg lists `.avcs`, the AVC (H.264) image sequence, but heifer (ADR-0024) decodes only HEVC, AV1 and uncompressed
items, so every such file failed. How should Xberg decode the `avc1` items of HEIF files? (xberg-io/xberg#5851)

## Decision Drivers

* No native codec library, as ADR-0024 decided for the other HEIF codecs.
* Monochrome (4:0:0) pictures: `heif-enc` writes them for a grey-scale page.
* `SecurityLimits` hold for the size that the bitstream declares, before its pixels are decoded.
* Builds on every target of the `heic` feature, WebAssembly included.

## Considered Options

* `rust_h264`
* `rusty_h264-decoder`
* `oxideav-h264`
* Remove `.avcs` from the format list

## Decision Outcome

Chosen option: "`rust_h264`", because it decodes monochrome, 4:2:0 and 4:2:2 at 8 and 10 bits through a public API, has
no dependencies, and reads the coded size without decoding.

heifer's container parser finds the primary item. `extraction/heif/avc.rs` checks the coded size against
`SecurityLimits`, decodes the picture, and applies the colour matrix, crop, rotation and mirror of the item.

### Consequences

* Good, because AVC-coded HEIF images read on every target without a native library.
* Bad, because the crate has `unsafe` code in its shared picture planes and its SIMD motion compensation.
* Bad, because PQ and HLG pictures are refused, wide-gamut colours are not converted to sRGB, and alpha items are ignored.

### Confirmation

`extraction/heif/avc/tests.rs` decodes a monochrome and a 4:2:0 sequence, compares the second with its source page,
checks the budget on the coded size, and feeds truncated and altered files to the decoder.

## Pros and Cons of the Options

### rusty_h264-decoder

* Good, because it has no `unsafe` code without its `asm` feature.
* Bad, because it refuses monochrome pictures.

### oxideav-h264

* Good, because it has no `unsafe` code and decodes every chroma format.
* Bad, because its decoder needs the `oxideav-core` framework, and the rest is hidden, unstable API.

### Remove `.avcs` from the format list

* Good, because it adds no dependency.
* Bad, because Xberg stops accepting a format it advertises.

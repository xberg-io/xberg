---
status: proposed
date: 2026-12-01
decision-makers: []
consulted: []
informed: []
---

# Decode HEIF, HEIC and AVIF with the pure-Rust heifer crate

## Context and Problem Statement

The `heic` feature decoded HEIF, HEIC and AVIF through libheif, a C library that
links libde265 (LGPL-3.0) and libaom, and in the Elixir encoder build x265
(GPL-2.0). Every release channel carried its own way of building, linking,
staging and licensing that stack: source builds in the Linux and Docker images,
a dynamic vcpkg triplet and DLL staging on Windows (ADR-0016), a static stack in
the macOS PHP extension, a GPL-3.0 Elixir NIF with a written source offer
(ADR-0015), and `dlopen` on first decode in the Unix CLIs (ADR-0019). The
default `cargo install xberg-cli` could not enable HEIC on Windows at all
(#1361). How should xberg decode HEIF-family images so that no artifact links,
ships or must license a native HEIF codec? (xberg-io/xberg#3478)

## Decision Drivers

* No build, package, archive or image links or ships libheif, libde265, libaom,
  dav1d or x265.
* At least the decoding quality, formats and security limits libheif gave.
* Builds with plain `cargo` on every target, with no system library or C toolchain.
* No `unsafe` code reached from untrusted input beyond what the workspace already has.

## Considered Options

* Decode and encode with heifer, a pure-Rust HEIF/HEIC/AVIF crate, and remove libheif.
* Keep libheif, with heifer as the first decoder and libheif as the fallback.
* Keep libheif as it is.

## Decision Outcome

Chosen option: "Decode and encode with heifer, and remove libheif", because it
is the only option that removes the native stack and its licensing from every
channel. The hybrid option keeps all the plumbing and the LGPL obligations for
the few files heifer rejects.

`heic` depends on `heifer` 0.10.2. `extraction/heif.rs` reads the image with
`heifer::read_info`, checks its dimensions against `SecurityLimits` before any
pixel is decoded, and decodes to sRGB with `heifer::decode_srgb_rgba8` under
`Options::with_max_pixels` (scaled to one-quarter of `max_content_size / 4` to
account for `heifer`'s 4x derived-image pixel allowance, without enabling
`with_fallback_to_coded_color`). Because `heifer` 0.10.2 rejects PQ/HLG HDR
transfer characteristics on the strict sRGB path, `extraction/heif.rs` and
`core/image_encode.rs` fall back to `heifer::decode_hdr_with_options` with
Reinhard shoulder tone-mapping only when that HDR error occurs, and re-encode
PNG as before. HEIF output (`ImageOutputFormat::Heif`) is encoded with
`heifer::EncodeOptions` via `encode_rgba8`. The `xberg-libheif` crate is removed and
no longer published. `heic-dynamic` stays as an alias of `heic` so existing
feature lists still build.

`heic` joins every target: `no-ort-target` (and so `wasm-target` and
`android-target`, which iOS also uses), `windows-target`, `windows-gnu-target`,
the desktop FFI default and its Go, Java, C# and Zig mirrors. `full-no-heic` is
removed; its other purpose, leaving candle out of the Intel macOS and Swift
cross-builds, moves to `full-no-candle` (`full` minus `candle-vlm-ocr`).
`xberg-cli`'s default features switch from `formats-no-heic` to `formats` so
`cargo install xberg-cli` includes pure-Rust HEIC/HEIF/AVIF out of the box,
while `formats-no-heic` stays for the `binstall` profile and opt-out builds.

The CI, vcpkg, Docker and release workflows stop building, staging and checking
libheif. vcpkg stays for boost and zlib (`x64-windows-static-md`, used by
`xberg-libwpd`). The notice generator no longer resolves codec components, so
`THIRD_PARTY_LICENSES.md` drops the libheif sections and the LGPL written offer.
The Windows `-no-gpl-lgpl` CLI archive and its licence audit are removed: with no
codec to compile out it would match the default archive. The x265 archive and
image checks stay, as guards against a native codec coming back.

Accepting this decision will supersede ADR-0015 (no artifact links x265 or
libheif, so the NIF needs no GPL licence or source offer), ADR-0016 (no Windows
libheif to link) and ADR-0019 (no libheif to open). Their status stays
`accepted` until this record moves from `proposed` to `accepted`.

### Consequences

* Good, because no artifact carries a copyleft codec any more.
* Good, because HEIC decoding builds on every target, including Windows
  without vcpkg.
* Good, because over 9,000 lines of CI, Docker, staging scripts and vendored
  codec notices go.
* Bad, because pixels can differ slightly from libheif: heifer upsamples chroma
  as Apple's decoder does (49 to 58 dB PSNR against libheif on real photos).
* Bad, because a truncated HEIC that libheif decoded partially is now a parsing
  error.
* Good, because HEIC, HEIF and AVIF decode on every platform and binding,
  WebAssembly, Android and iOS included.
* Bad, because the `full-no-heic` feature and the `-no-gpl-lgpl` Windows
  archive go away; users of either switch to `full-no-candle` and the default
  Windows archive.

### Confirmation

`heifer_matches_libheif_reference_decodes` in `extraction/heif.rs` compares
heifer's decode of the corpus files with libheif 1.23.7's, reduced to 8×8 block
means, and fails below a per-format PSNR floor. `CHANGELOG.md` gives the
corpus-wide comparison against libavif and dav1d. The release workflow contract
test `test_no_release_job_builds_or_ships_libheif` fails if a job builds,
stages or verifies a native HEIF codec again.

## Pros and Cons of the Options

### Decode and encode with heifer, and remove libheif

* Good, because no native codec, licence obligation or per-channel plumbing remains.
* Good, because HEIF output works in every build, not only those with an encoder.
* Bad, because it relies on a younger decoder; the parity test and fuzz target
  are the safeguards.

### Keep libheif as the fallback after heifer

* Good, because any file heifer rejects still decodes.
* Bad, because every channel keeps building, staging and licensing libheif.

### Keep libheif as it is

* Good, because nothing changes.
* Bad, because Windows `cargo install` keeps no HEIC, and the LGPL/GPL
  obligations and their CI stay.

## More Information

* heifer: <https://crates.io/crates/heifer>
* Supersedes [ADR-0015](0015-publish-the-encoder-enabled-elixir-nif-under-gpl-3-0-or-later.md),
  [ADR-0016](0016-link-the-windows-libheif-decoders-dynamically-to-meet-lgpl-3-0.md) and
  [ADR-0019](0019-open-libheif-on-first-heif-decode-in-the-unix-cli-release-builds.md).
  Their status is `superseded by ADR-0024`.

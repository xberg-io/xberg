# Attributions

`xberg-native-pdf` is published under the MIT licence (see `LICENSE`). This
document lists every third-party work the crate carries or derives from,
beyond the top-level `LICENSE`.

## Upstream: PDFOxide

The overwhelming majority of this crate's code is derived from
[`yfedoseev/pdf_oxide`](https://github.com/yfedoseev/pdf_oxide) ("PDFOxide")
by Yury Fedoseev, dual-licensed MIT OR Apache-2.0. `xberg-native-pdf` is a fork
that elects the MIT arm of that dual offer — taking a single arm of an
MIT-OR-Apache-2.0 dual licence is permitted by both licences.

`LICENSE` at the repository root reflects this lineage: it carries the
original "Copyright (c) 2025-present Yury Fedoseev" notice alongside
"Copyright (c) 2026-present Kreuzberg, Inc." for the fork's own contributions.
Upstream's pre-fork history is not reproduced in `CHANGELOG.md`; it lives in
this repository's git history and in the upstream project itself.

Upstream is the original project and where most users should go for the
unmodified library. Per upstream's trademark policy, describing this crate as
"a fork of PDFOxide" or "derived from PDFOxide" is explicitly permitted; using
upstream's names (`PDFOxide`, `pdf_oxide`) as the name of this distribution is
not, and no endorsement or affiliation with upstream or its author is implied.

## Bundled font files

The following font files are embedded into the compiled binary via
`include_bytes!` under `src/fonts/assets/`, each redistributed under its own
original licence:

| File                                    | Licence                                                                                                                          | Upstream                                                                                                |
| --------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------- |
| `DejaVuSans.ttf`, `DejaVuSans-Bold.ttf` | Bitstream Vera / DejaVu licence (permissive, requires renaming on modification) — full text in `src/fonts/assets/LICENSE-DejaVu` | DejaVu Fonts project; base glyphs © 2003 Bitstream, Inc.                                                |
| `DroidSansFallbackFull.ttf` (~4.0 MB)   | Apache License, Version 2.0                                                                                                      | Droid Sans Fallback, © Google Inc., from the Android Open Source Project (`frameworks/base/data/fonts`) |
| `NotoEmoji-Regular.ttf` (~419 KB)       | SIL Open Font License, Version 1.1                                                                                               | Noto Emoji (monochrome), © Google Inc. and contributors, <https://github.com/googlefonts/noto-emoji>    |

Source and licence claims for `DroidSansFallbackFull.ttf` and
`NotoEmoji-Regular.ttf` are as stated in `src/fonts/assets/LICENSE-fallback-fonts`;
this document does not independently verify upstream's copyright beyond that
file. `DejaVuSans.ttf` and `DejaVuSans-Bold.ttf` are covered by
`src/fonts/assets/LICENSE-DejaVu`, which is the Bitstream Vera-derived DejaVu
Fonts licence; note its requirement that modified fonts be renamed to avoid
the words "Bitstream" or "Vera".

`DroidSansFallbackFull.ttf` and `NotoEmoji-Regular.ttf` are gated behind the
`cjk-form-fonts` Cargo feature per `src/fonts/assets/LICENSE-fallback-fonts`;
they are only embedded in binaries that enable it.

### Test fixture fonts

`tests/fixtures/fonts/` contains `DejaVuSansMono.ttf` and
`StandardSymbolsPS.otf`, covered by `tests/fixtures/fonts/LICENSE`, which is
the same Bitstream Vera / DejaVu Fonts licence as `src/fonts/assets/LICENSE-DejaVu`.
These are test-only fixtures, not shipped in the compiled binary.

## Adobe data tables

The following tables are Adobe data, compiled into the binary. Both source
repositories are licensed BSD-3-Clause.

| Tables under `src/fonts/`                              | Upstream                                                                                | Licence text                             |
| ------------------------------------------------------ | --------------------------------------------------------------------------------------- | ---------------------------------------- |
| `adobe_glyph_list.rs`, `adobe_glyph_list/`             | Adobe Glyph List, <https://github.com/adobe-type-tools/agl-aglfn>                       | `src/fonts/LICENSE-Adobe-AGL`            |
| `cid_mappings/adobe_{cns1,gb1,japan1,korea1}.{rs,bin}` | `cid2code.txt`, <https://github.com/adobe-type-tools/cmap-resources>                    | `src/fonts/LICENSE-Adobe-CMap-Resources` |
| `cns_euc/horizontal.rs`, `cns_euc/vertical.rs`         | `CNS-EUC-H` and `CNS-EUC-V` CMaps, <https://github.com/adobe-type-tools/cmap-resources> | `src/fonts/LICENSE-Adobe-CMap-Resources` |

### Matching upstream revisions

No generator script for these tables is committed, and the revision they were
originally generated from was not recorded. The revisions below were found by
comparing the tables with upstream, so they say what the tables match, not what
they were generated from.

| Tables                      | Upstream file and revision                                                                | Result                                                                            |
| --------------------------- | ----------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------- |
| `adobe_glyph_list/`         | `agl-aglfn` `glyphlist.txt` at `4036a9ca80a62f64f9de4f7321a9a045ad0ecfd6`                 | All 4281 names match                                                              |
| `cid_mappings/adobe_gb1`    | `cmap-resources` `Adobe-GB1-6/cid2code.txt` at `f5cf3bca7fdfeaceb77aa82847e974f2306c20b4` | Exact                                                                             |
| `cid_mappings/adobe_korea1` | `cmap-resources` `Adobe-Korea1-2/cid2code.txt` at the same revision                       | Exact                                                                             |
| `cid_mappings/adobe_cns1`   | `cmap-resources` `Adobe-CNS1-7/cid2code.txt` at the same revision                         | No exact match: CID 551 differs                                                   |
| `cid_mappings/adobe_japan1` | `cmap-resources` `Adobe-Japan1-7/cid2code.txt` at the same revision                       | No exact match: 30 CIDs differ                                                    |
| `cns_euc/`                  | `cmap-resources` `Adobe-CNS1-7/CMap/CNS-EUC-H` and `-V` at the same revision              | Exact, apart from the one-byte ASCII range, which `cns_euc/mod.rs` decodes itself |

At every CID that differs in `adobe_cns1` and `adobe_japan1`, the table holds
the first value of the UCS2 column, a radical, where the rule below takes the
ideograph. Regenerating those two tables would therefore change extracted text.

### Regenerating

- `adobe_glyph_list/`: one `phf` entry per line of `glyphlist.txt`, mapping the
  name to its first code point. The entries are split over `part01.rs` to
  `part05.rs` to stay within the file size limit.
- `cid_mappings/adobe_*.bin`: for each CID of `cid2code.txt`, take the values
  of the `Uni*-UCS2` column, or the first value of the `Uni*-UTF32` column when
  that is `*`. Drop the `v` suffix and values above U+FFFF. If a value outside
  the radical blocks U+2E80 to U+2FDF remains, drop the radicals. Write the
  first value left as a little-endian `u16` at index CID, with zero for a CID
  that has none, up to the last mapped CID. Update the entry count and
  fingerprint pinned by each table's test.
- `cns_euc/`: the `cidrange` and `cidchar` entries of the CMap as sorted
  `(first_code, last_code, first_cid)` tuples, without the one-byte range.

The licence files are the upstream `LICENSE.md` of each repository, copied
verbatim. The `agl-aglfn` `LICENSE.md` carries no copyright line, so
`LICENSE-Adobe-AGL` begins with the one from the header of its `glyphlist.txt`.

`cid_mappings/adobe_arabic.rs` is a hand-written identity range over the Unicode
Arabic block, not Adobe data.

### Core 14 font metrics

`src/fonts/std14_widths.rs` and `src/fonts/font_dict.rs` hard-code advance widths
and ascent/descent values taken from Adobe's Core 14 AFM files, for fonts that do
not supply their own.
The AFM files themselves are not distributed with this crate. Their copyright
notices and the terms from the `MustRead.html` that accompanies them are in
`src/fonts/LICENSE-Adobe-Core14-AFM`, taken from
<https://download.macromedia.com/pub/developer/opentype/tech-notes/Core14_AFMs.zip>.

## Non-MIT/Apache-2.0 dependencies

This crate ships under MIT alone. `deny.toml`'s `[licenses]` section is the
authoritative allow list of every licence its dependency graph may carry;
run `cargo deny check licenses` for the complete, current picture. The
permissive, non-MIT/Apache-2.0 licences on that list, and why each is present,
per `deny.toml`'s own comments:

- **BSD-3-Clause** — carried by `tiny-skia`, which enters through the
  rendering path.
- **BSD-2-Clause** — carried by `arrayref`, also on the rendering path.
- **Unicode-3.0**, **Zlib**, **ISC**, **CC0-1.0**, **BSL-1.0** — permissive
  licences carried by other transitive dependencies; see `deny.toml` for
  details.

`deny.toml` records a locked decision against MPL-2.0 and any GPL/AGPL/SSPL
licence in the dependency graph; see that file for the rationale.

This section covers dependencies whose licence is not MIT or Apache-2.0. The
crate's ~100 transitive MIT/Apache-2.0 dependencies are not enumerated here;
`cargo deny check licenses` is the source of truth for the full dependency
licence inventory.

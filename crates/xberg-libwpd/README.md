# xberg-libwpd

WordPerfect (`.wpd`, `.wp5`, `.wp6`, and the wider WordPerfect binary family
from WP 4.2 through the X-series) text extraction for
[Xberg](https://xberg.io), backed by [libwpd](https://libwpd.sourceforge.net/)
and its document-model dependency
[librevenge](https://wiki.documentfoundation.org/DLP/Libraries/librevenge).

Implementation detail of `xberg`: no stability guarantee outside the items
`xberg` uses.

## How it works

libwpd exposes no `extract()` call. It drives librevenge's SAX-like
`RVNGTextInterface`: the caller supplies a concrete implementation and libwpd
invokes its callbacks. A hand-written C++ shim (`src/shim.cpp`) implements that
interface, records the document as a flat, format-agnostic model, and exposes it
through a small C API. `src/lib.rs` decodes that model into a `WpdDocument`: an
ordered stream of `WpdEvent`s plus `WpdMetadata`. The crate renders neither text
nor Markdown; the caller does that from the events.

The example is marked `ignore` because it is a fragment: `bytes` stands for a
document the caller has read.

```rust,ignore
use xberg_libwpd::WpdEvent;

if xberg_libwpd::is_supported(&bytes) {
    let document = xberg_libwpd::extract_document(&bytes)?;
    let mut text = String::new();
    for event in &document.events {
        match event {
            WpdEvent::Text(run) => text.push_str(run),
            WpdEvent::Space => text.push(' '),
            WpdEvent::Tab => text.push('\t'),
            WpdEvent::LineBreak => text.push('\n'),
            WpdEvent::ParagraphEnd => text.push('\n'),
            _ => {}
        }
    }
    let title = document.metadata.title;
}
```

Footnotes, endnotes, comments, text boxes, headers and footers are each
bracketed by their own start and end events, so the caller decides where they
go. Tables keep their rows, cells, covered cells, column and row spans and
header-row flags.

## Building

`build.rs` decompresses the librevenge, libwpd and boost-header archives
committed under `vendor/` (checksum verified) and compiles them together with
the shim into one static library, using the C++ toolchain via the `cc` crate.
Nothing is downloaded and no system boost is needed. See
[`vendor/PROVENANCE.md`](vendor/PROVENANCE.md) for the upstream sources.

### Requirements

- A C++17 compiler.
- zlib for librevenge's zip stream: built from source by `libz-sys` on Linux
  and macOS; on Windows with MSVC, `vcpkg install zlib:x64-windows-static-md`
  (resolved via `VCPKG_ROOT`/`VCPKG_INSTALLATION_ROOT`).

## Platform support

Desktop only: Linux (glibc and musl), macOS, and Windows (MSVC). On any other
target the crate compiles to stubs (`is_supported` returns `false` and
`extract_document` returns `WpdError::UnsupportedPlatform`), so wasm/android builds pull in no C++
toolchain.

## Licensing

The code of this crate is MIT (`LICENSE`). libwpd and librevenge are used under their MPL-2.0 arm, and
their unmodified source archives are redistributed under `vendor/`. librevenge's
OLE2 reader (`RVNGOLEStream`) is derived from POLE and carries a BSD-3-Clause
notice, and the boost headers are BSL-1.0. MPL-2.0 is file-level copyleft and
permits static linking into a differently-licensed larger work. The texts are in `LICENSE-MPL-2.0`,
`LICENSE-BSD-3-Clause` and `LICENSE-BSL-1.0`.

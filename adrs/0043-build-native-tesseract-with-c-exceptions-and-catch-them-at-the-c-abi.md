---
status: proposed
date: 2026-12-22
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
---

# Build native Tesseract with C++ exceptions and catch them at the C ABI

## Context and Problem Statement

`xberg-tesseract` built Tesseract with `-fno-exceptions` and patched the one
`throw` that rejected. Tesseract 5.5.6 throws `std::length_error` for an array
it cannot hold and uses `try`/`catch` to turn an oversized line image into a
failed read. A C++ exception that reaches a Rust frame aborts the process or is
undefined behaviour. How should the bundled build compile these sites?

## Decision Drivers

* Keep upstream's recovery from crafted or oversized images.
* No C++ exception crosses the C ABI into Rust.
* Do not carry a growing source patch across Tesseract releases.

## Considered Options

* Enable exceptions on native targets and catch at the C ABI in `shim.cpp`.
* Keep `-fno-exceptions` and rewrite every `throw`, `try` and `catch`.

## Decision Outcome

Chosen option: "Enable exceptions on native targets and catch at the C ABI in
`shim.cpp`", because it keeps upstream's error handling.

Native targets (Linux glibc and musl, macOS, iOS, Android, MinGW) compile
Tesseract with the compiler's default exception support; MSVC adds `/EHsc`,
which overriding `CMAKE_CXX_FLAGS` had dropped. `shim.cpp` wraps each C entry
point that xberg calls and that can allocate or run recognition, and returns
that function's failure value. The shim builds with `/EHs /EHc-` on MSVC,
because `/EHc` lets the compiler assume an `extern "C"` call never throws.

WebAssembly keeps `-fno-exceptions`: `build.rs` turns each `throw` into
`std::abort` and removes the `try` blocks, so an oversized image traps.

### Consequences

* Good, because an oversized line fails that read instead of ending the process.
* Good, because `std::bad_alloc` from the wrapped calls now becomes an error.
* Bad, because a new C entry point that can run recognition needs a shim.
  Iterator accessors and the other entry points stay unwrapped, where an
  allocation failure still ends the process.
* Bad, because WebAssembly still traps.

### Confirmation

The WASM patch in `build.rs` asserts that the source it rewrites is present,
and `shim.cpp` holds the wrapped entry points that `api.rs` links by name.

## Pros and Cons of the Options

### Enable exceptions and catch at the C ABI

* Good, because no new source patches on native targets.
* Bad, because the binary carries exception tables.

### Keep `-fno-exceptions` and rewrite the sources

* Good, because nothing can unwind.
* Bad, because a recoverable oversized image would abort the process, and each
  release needs the patch redone.

## More Information

* [Tesseract 5.5.6](https://github.com/tesseract-ocr/tesseract/releases/tag/5.5.6)
* [MADR](https://adr.github.io/madr/)

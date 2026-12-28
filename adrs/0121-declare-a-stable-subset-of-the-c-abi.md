---
status: accepted
date: 2026-12-26
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Declare a stable subset of the C ABI and version the library for 2.x

## Context and Problem Statement

`crates/xberg-ffi` exports 3,533 functions, 3,532 of them declared in `include/xberg.h`. Most are per-field accessors
that the generator emits for the bundled Go, Java, C# and Zig wrappers. Which part of this surface is supported for
C callers in 2.x, how is it named, and how does a caller detect a library built for another ABI?

## Considered Options

* Cut the surface to about 60 functions and move the per-field accessors behind JSON
* Keep the generated surface and declare a named subset stable
* Keep every export stable

## Decision Outcome

Chosen option: "Keep the generated surface and declare a named subset stable", because cutting the surface changes four
wrappers, and a promise over every export would freeze each config and result field. Cutting it stays follow-up work.

### Stable subset

For the 2.x series these keep their signatures and meaning:

* Extraction: `xberg_extract`, `xberg_extract_batch` and `xberg_extract_batch_json`, with their `_cancellable` forms
  and the `_owned` forms of the first two, and `xberg_cancel_token_new`, `_cancel` and `_free`.
* Inputs, config and results: `xberg_extract_input_from_bytes`, `_from_uri`, `_from_json`, `_from_json_with_bytes` and
  `_free`; `xberg_extraction_config_from_json`, `_to_json` and `_free`; `xberg_extraction_result_from_json`, `_to_json`
  and `_free`.
* Embeddings and MIME types: `xberg_embed_texts`, `xberg_embedding_config_from_json`, `_to_json` and `_free`,
  `xberg_detect_file_mime_type` and `xberg_canonical_mime_type`, with their `_len` companions where they exist.
* Plugins: `register`, `unregister`, `clear` and `list` for each of the eight plugin traits, and their
  `Xberg<Trait>VTable` types.
* Errors, memory and versions: `xberg_last_error_code`, `_context`, `_error_type` and `_variant`, `XbergHandle`,
  `XbergErrorCode`, `xberg_free_string`, `xberg_free_bytes`, `xberg_version` and `xberg_abi_version`.

Every other declaration is internal to the bundled wrappers and may change in any release. The JSON that stable
functions read and write follows the compatibility of the Rust types it serializes.

### Naming

Public functions start with `xberg_`, macros with `XBERG_` and types with `Xberg` or `XBERG`. The handle, error code
and vtable types are `XbergHandle`, `XbergErrorCode` and `Xberg<Trait>VTable`. A public name carries no generator name
and no doubled prefix.

### ABI version

The header is to define `XBERG_ABI_VERSION` and the library to export `xberg_abi_version()`, set by `abi_version` in
`[crates.ffi]` of `alef.toml`, starting at 1. It is raised by one in a release that removes or changes any export,
struct layout or error code, internal ones included, because the wrappers call them. Additions do not raise it. The
Go, Java, C# and Zig wrappers are to compare the two numbers when they load the library, and the Linux and Android
shared libraries to carry the number in their SONAME.

### Local Linux build artifacts

For a custom Cargo directory, stage the loader alias using the actual shared library path from the completed build.

```bash
./scripts/ci/stage-ffi-soname.sh --artifact /path/to/libxberg_ffi.so crates/xberg-ffi/include/xberg.h
```

The local Go staging command also accepts the built shared library path and creates its loader alias in the Go package.

### Vtable growth

Each plugin vtable starts with `struct_size`. Callbacks are only appended, and their signatures do not change. The
library reads no further than `struct_size`, treats callbacks past it as null, and rejects a size too small for the
destructors or a registration without a required callback. It takes ownership of `user_data` only when registration
returns 0.

### Consequences

* Good, because C callers have a bounded surface to build against.
* Good, because a wrapper loaded against another ABI fails at load time with both version numbers.
* Bad, because the header does not yet mark which declarations are internal.
* Bad, because the `XBERGXbergError` type and the `alef_cancel_token` parameter names break the naming rule until the
  generator changes.
* Bad, because until `abi_version` is set and the generator writes a SONAME, a mismatched library still loads and
  fails at an arbitrary call.
* Bad, because a change to an internal accessor raises the ABI version that C callers of the stable subset also check.

### Confirmation

`mise run ffi:verify:header` fails when the committed header differs from cbindgen output, and
`mise run ffi:verify:declarations` compares the hand-written declarations with the header. On pushes to `main`, the
FFI lint job compares stable declarations with the previous tip and requires a version increment for incompatible
changes. The vtable rules are covered by
`crates/xberg-ffi/tests/vtable_struct_size.rs`.

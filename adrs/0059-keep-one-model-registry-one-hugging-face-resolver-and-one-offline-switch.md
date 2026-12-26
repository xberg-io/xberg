---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep one model registry, one Hugging Face resolver and one offline switch

## Context and Problem Statement

Each model family had its own manifest type, downloader and offline rule, and the copies drifted. Where do the pinned
files of a model live, what downloads them, and what turns downloading off?

## Considered Options

* One registry and resolver in `xberg`, with the resolver injected into leaf crates
* A new shared download crate
* Keep per-family code and hold the copies together with parity tests

## Decision Outcome

Chosen option: "One registry and resolver in `xberg`, with the resolver injected into leaf crates", because the leaf
crates are implementation detail of `xberg` (ADR-0045, helper crates) and need no download code of their own.

* `models::manifest()` lists every pinned file of every compiled family with one entry type: family, repository,
  revision, repository-relative path, SHA-256, size and source URL. Hashes come from each family's own checksum
  manifest or inventory. Sizes those lack are recorded in `models/sizes.tsv`, taken from the Hugging Face API at the
  pinned revision. A file with no size or hash is reported as 0 or empty and fails the registry tests. Models the
  caller names are not listed.
* Hugging Face artifacts that `xberg` downloads resolve through `hf_resolve_file` or
  `hf_resolve_file_with_progress`, which search the read-only store of ADR-0029 and verify a pinned SHA-256 when the
  caller passes one.
* A leaf crate that needs a model file receives a resolver from `xberg`.
* `XBERG_OFFLINE` or a Hugging Face offline variable stops model downloads.
* Exceptions: tessdata has its own cache and mirrors, and formula recognition downloads its own release files until
  they are mirrored to Hugging Face. Both honour the offline switch. Tree-sitter grammar downloads have not been checked
  against it.

### Consequences

* Good, because there is one offline rule and one place that lists pinned files.
* Bad, because `relative_path` changes meaning for consumers of the earlier per-family manifests.
* Bad, because adding or repinning a preset, a Whisper export or a Candle release means updating `sizes.tsv` or
  `whisper.sha256sum` in the same change.

### Confirmation

* `lists_exactly_the_compiled_families` and `every_entry_is_pinned_and_repository_relative` in `models`, run with
  `--features full`, and again with `captioning-onnx` and `classification-onnx` for the local families.
* `offline_mode_reads_each_of_its_variables`, `offline_cache_miss_and_corruption_never_refresh_from_network`,
  `offline_mode_refuses_a_missing_language_pack` and `offline_mode_refuses_missing_formula_models`.

---
status: proposed
date: 2026-12-12
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
amends: ["0018"]
---

# Serve models from a read-only store and persist their verification

## Context and Problem Statement

Every replica resolves models into one writable cache, and the Helm chart's seed-cache init container
copies the ~1 GB image cache into each pod's volume. Each pod therefore holds private inodes, so a
node pays the page cache once per pod instead of once. Separately, `verify_sha256` remembers a
verified file only in memory (ADR-0018), so every process re-hashes every model on start, about
0.5 ms per MB (xberg-io/xberg#3847, #3848).

How should deployments share one copy of the models, and may that copy's verification be remembered
across processes without weakening the pinned digests?

## Decision Drivers

* One page-cache copy per node regardless of replica count.
* The pinned SHA-256 of every model stays enforced.
* Nothing may write to the shared store at run time.
* Unset behaviour is unchanged.
* A persisted record must not be forgeable by whoever can alter the model bytes.

## Considered Options

* `XBERG_MODEL_PATH`: ordered read-only Hugging Face cache roots searched before the writable cache,
  with an optional root-owned manifest of verified identities (chosen).
* Keep copying into a per-pod writable cache.
* Mount the writable cache read-only and skip verification.

## Decision Outcome

Chosen option: the read-only store with a root-owned manifest, because it shares inodes across pods
and keeps every pinned digest enforced.

* `XBERG_MODEL_PATH` is a platform-separated list of hf-hub cache roots. A lookup tries each root
  local-only and in order, then the writable cache. Store files are verified like any cached file; a
  corrupt one is never repaired in place (offline it is an error, online the writable cache receives a
  fresh download) and is never moved. Roots that cannot be read are skipped with a warning.
* `xberg cache seal-model-store <root>` (run as root) writes `<root>/.xberg-store-manifest`, one line
  per regular file: device, inode, size, mtime and ctime (seconds, nanoseconds), SHA-256, relative
  path. `verify_sha256` skips hashing a file only when a manifest in a store root records its resolved
  path with the expected digest and the file's current identity, and only when the file, each
  directory up to the root and the manifest are owned by root, not group- or world-writable, and the
  effective user is not root. Any other case hashes as before. The pinned-file record the ADR-0018
  graph cache requires is made for a vouched file as for a hashed one.

This amends ADR-0018's rule that verification is never written to disk: the record may be on disk
only where its writers are the principals who could already replace the model, and is checked
against the file's identity on every use.

### Consequences

* Good, because replicas share one set of inodes and start without re-hashing.
* Bad, because the manifest holds device numbers: seal on the filesystem the store is served from
  (an init step or entrypoint), or a different mount hashes as today.
* Bad, because identity is timestamp-based: a write in place that lands in the same timestamp tick
  as the seal and keeps size is not detected. Root, or a principal with block-device access, is not
  defended, as in ADR-0018.

### Confirmation

Unit tests resolve a model from a mode-0555 store with no download or write, fail a corrupt store
file, and show that a manifest is honoured only for an unchanged identity, matching digest, and
root-owned unwritable store.

## More Information

* ADR-0018 for the in-memory record and the saved-graph provenance rule.

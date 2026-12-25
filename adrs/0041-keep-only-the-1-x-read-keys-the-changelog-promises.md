---
status: proposed
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep only the 1.x read keys the changelog promises

## Context and Problem Statement

2.0 reads several 1.x keys and shapes through serde aliases and custom deserializers. Some the changelog promises for
the whole 2.x series, others it never mentioned, and each one is a second spelling that has to be kept and tested. Which
stay?

## Considered Options

* Keep only what the changelog promises
* Keep every 1.x shim

## Decision Outcome

Chosen option: "Keep only what the changelog promises", because a major release is the one chance to drop the rest. The
promised keys stay for all of 2.x, the chunking keys `max_chars`, `max_characters` and `max_overlap` among them.
`CandleOcrConfig` also keeps its `cache-dir`, `hf-revision` and `revision` spellings: it accepts unknown keys, so
removing them would ignore a caller's setting without an error.

### Consequences

* Good, because each remaining alias has a stated reason and an end date.
* Bad, because input that uses a removed spelling fails or has to be rewritten on upgrade.

### Confirmation

The tests beside each affected type assert that a removed key is refused and that the kept spelling is read.

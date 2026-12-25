---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Run the feature matrix as a local gate that CI reads from the same file

## Context and Problem Statement

Code used under one feature set and defined under another kept breaking narrow builds after merge. Pull requests run
no CI, so the check that could catch it has to run somewhere else.

## Considered Options

* A local `mise` task named in the merge checklist, reading the file CI builds its matrix from.
* Keep the matrix inline in `ci-rust.yaml`, run only on `main`.

## Decision Outcome

Chosen option: "A local mise task reading the file CI reads", because it can run before a merge and one list cannot
drift from the other.

### Consequences

* Good, because a broken feature set can be found before it reaches `main`.
* Bad, because the gate depends on the author running it; nothing enforces it on a pull request.

### Confirmation

`mise run rust:check:feature-matrix` and the `feature-matrix` job of `.github/workflows/ci-rust.yaml` both read
`scripts/ci/rust/feature-matrix.txt`. `scripts/ci/rust/test_feature_matrix.py` tests the task, and
`.ai-rulez/context/area-map.md` names it in the pre-merge gates.

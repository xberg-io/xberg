---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Require a green dry run of the same commit before publishing

## Context and Problem Statement

A crates.io publication cannot be undone, and the Python, Ruby, PHP and Elixir builds resolve the core crates
from crates.io, so those builds cannot run before it. A defect they find arrives after the version is spent.

## Decision Drivers

* No irreversible publication of a commit whose release builds have not run.
* The publish order stays as it is.

## Considered Options

* Require a successful dry run of the same commit in `prepare`.
* Move `publish-crates` after the binding builds.
* Leave the order of dry run and release to the release procedure.

## Decision Outcome

Chosen option: "Require a successful dry run of the same commit", because the binding builds cannot precede
`publish-crates`, and a written procedure does not stop a run.

A dry run with all targets uploads an artifact named after the commit it built. A real run looks that name up
before it creates or moves anything, and accepts it only from a successful dispatched run of `publish.yaml`.

### Consequences

* Good, because a commit that cannot be built stops before any registry or tag changes.
* Bad, because every release needs a full dry run first, and a retry after 90 days needs a new one.
* Bad, because a dry run takes its workflow from the dispatch branch, not from the commit it builds.
* Bad, because PHP and Elixir artifacts are only partly built on a dry run.

### Confirmation

`scripts/ci/test_publish_workflow_contracts.py` runs the lookup against a stubbed `gh` and requires the step to
precede the retag and release-creation steps.

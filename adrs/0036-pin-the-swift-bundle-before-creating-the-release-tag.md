---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Pin the Swift bundle before creating the release tag

## Context and Problem Statement

SwiftPM reads the root `Package.swift` of the release tag, and its binary target names the checksum
of a bundle attached to that release. The bundle is built from the released source and is not
reproducible, so its checksum is unknown until it is built. Publish Release built it after the tag
existed, then rewrote `Package.swift` and force-moved the tag and the `release/swift/<version>`
branch. A tag that moves changes what every earlier consumer and published artifact refers to.

## Decision Drivers

* A release tag names one commit for its whole life.
* The pinned checksum and the attached bytes always agree.
* The per-triple build stays within the runner time limit.

## Considered Options

* Prepare the bundle before the tag in a separate local workflow built from the shared actions.
* Call `xberg-io/actions` `reusable-swift-release-prepare.yml`.
* Keep moving the tag after publishing the bundle.

## Decision Outcome

Chosen option: "Prepare the bundle before the tag in a separate local workflow", because it is
the only option that keeps the tag fixed and the build inside the time limit.
`prepare-swift-release.yaml` builds one triple per job, assembles the bundle, commits its checksum
to `main`, creates the tag once on that commit and attaches the bundle and its receipt to the draft
release. Publish Release verifies the pin and creates the `release/swift/<version>` branch without
force. The shared reusable workflow builds every triple in one job, which exceeds the time limit,
and takes no prebuilt libraries.

### Consequences

* Good, because neither preparing nor publishing a release moves a tag or branch.
* Good, because a checksum mismatch fails the release before it is finalized.
* Bad, because the explicit `republish` input still moves the tag. If the `release/swift/<version>` branch exists,
  the Swift verification of that run fails and blocks finalization, even when `Package.swift` and the bundle are
  unchanged.
* Bad, because releasing takes one more manual step before the dry run.
* Bad, because the release App must be allowed to push to the protected `main` branch.
* Bad, because the local workflow repeats the steps of the shared reusable workflow.

### Confirmation

`scripts/ci/test_publish_workflow_contracts.py` rejects a forced tag or push in both workflows,
requires pin and verification before the tag is created, and requires finalization to wait for the
verification job.

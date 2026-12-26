---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Keep a draft release on re-run and never replace a published asset

## Context and Problem Statement

A release stays a draft until its assets are verified. A re-run of the publish workflow meets that draft, which only a
token with push access can read, and may rebuild assets whose checksums were already published.

## Considered Options

* Keep the draft, let every job that reads it see it, and refuse to overwrite uploaded assets.
* Always rebuild and upload again on a re-run.

## Decision Outcome

Chosen option: "Keep the draft and refuse to overwrite", because published checksums name the bytes of an asset, and
a rebuild does not reproduce them.

### Consequences

* Good, because a re-run completes a release without changing what was already uploaded.
* Bad, because a wrong asset has to be deleted by hand before a re-run can replace it.
* Bad, because jobs that read the draft need a token with push access.

### Confirmation

`scripts/ci/test_publish_workflow_contracts.py` requires `clobber: "false"` on every release upload, the
`scripts/ci/drop-existing-release-assets.sh` step before it, and push access for every job that reads the draft.

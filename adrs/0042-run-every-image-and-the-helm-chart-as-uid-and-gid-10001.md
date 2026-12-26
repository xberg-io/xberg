---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Run every image and the Helm chart as UID and GID 10001

## Context and Problem Statement

The CLI image ran as `10001:10001`, Core and Full as a system user whose UID was assigned at build time, and the Helm
chart as `1000:1000`. A cache volume written by one was not writable by another.

## Considered Options

* One fixed `10001:10001` in every image and the chart.
* Keep a separate user for each image and the chart.

## Decision Outcome

Chosen option: "One fixed 10001:10001", because a volume written by any image or release then stays writable by the
others, and the CLI image already used it.

### Consequences

* Good, because bind mounts and volumes can be prepared with one known owner.
* Bad, because volumes written under an earlier UID need a one-time `chown`.

### Confirmation

`scripts/tests/bats/helm_chart.bats` checks the chart user and its init container, and
`scripts/ci/docker/test_docker.py` checks the identity inside each image.

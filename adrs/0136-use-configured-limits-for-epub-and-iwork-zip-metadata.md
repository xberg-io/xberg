---
status: accepted
date: 2026-12-29
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
amends: ["0082"]
---

# Use configured limits for EPUB and iWork ZIP metadata

## Context and Problem Statement

ADR 0082 kept private 16 MiB ceilings for EPUB ZIP members and iWork ZIP metadata. Those ceilings overrode larger
limits configured by callers even though the shared package reader already bounded member and archive reads.

## Considered Options

* Retain the private 16 MiB ceilings.
* Apply the configured package limits to EPUB members and iWork metadata.

## Decision Outcome

Chosen option: "Apply the configured package limits to EPUB members and iWork metadata", because callers should be
able to set the member size limit for these reads. The shared package reader applies `max_content_size` per member and
`max_archive_size` across the archive. iWork still limits IWA Snappy expansion separately to at most 64 MiB.

### Consequences

* Good, because callers can raise or lower the ZIP member limit for EPUB and iWork metadata.
* Bad, because raising the configured limit can increase memory use during these reads.

### Confirmation

[#5568](https://github.com/xberg-io/xberg/pull/5568) and [#5569](https://github.com/xberg-io/xberg/pull/5569) cover
reads above the former ceiling and refusal under a lower configured limit.

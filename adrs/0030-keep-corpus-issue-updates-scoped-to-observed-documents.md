---
status: proposed
date: 2026-12-16
decision-makers: ["Na'aman Hirschfeld"]
consulted: []
informed: []
---

# Keep corpus issue updates scoped to observed documents

## Context and Problem Statement

The nightly corpus check reads the whole corpus. The push check can read only
selected documents, and the two reports may arrive in either commit order.
A shared commit marker lets an earlier focused success hide an unrelated
nightly regression or close a nightly failure without proving recovery.

## Considered Options

* Make only nightly reports write issues.
* Order all reports with one commit marker for the corpus.
* Keep a full-run marker and per-document evidence from focused runs.

## Decision Outcome

Chosen option: "Keep a full-run marker and per-document evidence from focused
runs", because it preserves immediate reports for changed documents and lets
a late full report apply findings beyond the newer focus.

The serialized reporter uses commit ancestry to order evidence and the
findings artifact to determine scope. A full success advances the full-run
marker. A focused success records the commit for each observed document,
including clean results. Older reports preserve newer focused evidence where
their documents overlap. When a full report changes references, only documents
protected by newer focused evidence remain in the old group. The reporter
tracks focused and full run failures separately, and focused recovery must be
at least as recent as the last focused failure it resolves.

### Consequences

* Good, because issue grouping and first-red history survive a late report
  without hiding regressions outside its protected documents.
* Good, because the serialized reporter shares the existing epic and does
  not need a separate data store or workflow parameter.
* Bad, because focused evidence consumes part of the issue body. A full
  report prunes entries it has reached. The reporter refuses to mutate
  issues if the compressed marker would exceed half of the issue-body budget.

### Confirmation

The fake-GitHub cases in `scripts/ci/test_corpus_report_flow.py` exercise
newer focused failures, out-of-order full findings, mixed-reference groups,
and replay without duplicate issue writes.

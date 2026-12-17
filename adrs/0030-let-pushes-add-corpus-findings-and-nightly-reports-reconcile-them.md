---
status: accepted
date: 2026-12-17
decision-makers: ["Tobias", "Na'aman Hirschfeld"]
consulted: []
informed: []
---

# Let pushes add corpus findings and nightly reports reconcile them

## Context and Problem Statement

The corpus word check runs nightly across the full corpus and after main-branch pushes that may read
only selected documents. The two workflows share a serialized issue-reporting queue, but their results
can arrive out of commit order. A successful focused run cannot establish whether a failure elsewhere
in the corpus has recovered.

## Considered Options

* Make only nightly reports write issues.
* Track per-document observations from pushes so both report types can update open groups.
* Let pushes add findings and nightly reports reconcile open issues.

## Decision Outcome

Chosen option: "Let pushes add findings and nightly reports reconcile open issues", because it surfaces
new regressions promptly while reserving recovery decisions for complete observations.

A push report, including one that read the full corpus, may file a new group or a missing run-failure
issue. It may add missing parent links and update the epic's list while preserving existing overflow
counts and the last applied full-run marker. It leaves existing group and run-failure issue contents,
comments, and state untouched.

Only a complete successful nightly report can advance the full-run marker and reconcile groups.
The reporter checks commit ancestry against the last applied full run and preserves groups and run
failures filed at a newer commit. A late nightly can still apply findings outside those newer groups
when it descends from the last applied full run. A missing shard is a run failure, including when a
surviving artifact has no reference.

### Consequences

* Good, because a selected-document push can flag a new loss without closing an unrelated issue.
* Good, because the serialized reporter needs no additional record of per-document push observations.
* Bad, because a push that sees recovery or changes to an open finding must wait for nightly reconciliation.

### Confirmation

The fake-GitHub cases in `scripts/ci/test_corpus_report_flow.py` cover flat artifacts, missing shards,
nightly overflow preservation after a push, and a full-corpus push that leaves the nightly failure and
marker intact. They also cover late nightly findings outside a newer push selection and preservation of
groups and failures filed at newer commits.

## More Information

* [Implementation and review in #4455](https://github.com/xberg-io/xberg/pull/4455)

---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Reject removed options in published skill sources

## Context and Problem Statement

The published skills teach agents how to call Xberg. They are generated from `plugin/.ai-rulez/`, so a copy that still
names an option removed in a major release matches its source and passes the drift check. How is such a name kept out?

## Considered Options

* Review the skill sources by hand
* Check a denylist over the skill sources
* Check a denylist over the generated copies

## Decision Outcome

Chosen option: "Check a denylist over the skill sources", because the sources are what people edit, and the existing
drift check already covers the generated copies.

* `scripts/ci/check_skill_denylist.py` scans every file under `plugin/.ai-rulez/`.
* A line that names a removed option on purpose carries `<!-- migration -->`.
* `mise run release:test:contracts`, which CI runs, and `mise run plugin:verify` run the check.

### Consequences

* Good, because a removed name fails CI.
* Bad, because each removal has to be added to the list.
* Bad, because the check cannot find a wrong statement that uses current names.

### Confirmation

`scripts/ci/test_check_skill_denylist.py`.

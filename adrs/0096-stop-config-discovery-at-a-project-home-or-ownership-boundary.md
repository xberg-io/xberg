---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Stop config discovery at a project, home or ownership boundary

## Context and Problem Statement

A project-level config file should be found from a subdirectory of the project, and the user should be able to tell
which file was loaded. How far does discovery search?

## Considered Options

* Search to the filesystem root
* Search only the working directory
* Stop at a project, home or ownership boundary

## Decision Outcome

Chosen option: "Stop at a project, home or ownership boundary", because it keeps project-level config files working
and ties the search to the project.

* Discovery stops after the first directory that contains `.git` or is the home directory, and before a directory
  the current user does not own (Unix).
* The per-user config directory is still checked afterwards.

### Consequences

* Good, because the loaded path is logged, and `serve` and `mcp` accept `--no-config-discovery`.
* Bad, because a config above the repository root or in a directory owned by another user needs `--config`.
* Bad, because the ownership boundary follows the current user, so it narrows the search less for root.

### Confirmation

* The `find_config_in_ancestors` tests in `crates/xberg/src/core/config/extraction/loaders.rs`.

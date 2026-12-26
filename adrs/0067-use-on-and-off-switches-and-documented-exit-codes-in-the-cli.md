---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Use on and off switches and documented exit codes in the CLI

## Context and Problem Statement

On/off flags took a value, `--output` and `--output-dir` meant different things per command, keys could be passed as
arguments, and most failures exited 1. What is the command grammar of 2.0?

## Decision Drivers

* A script can tell why a command failed.
* A secret does not appear in a process list.
* A flag means the same thing on every command.

## Considered Options

* Switch pairs and documented exit codes
* Keep flags that take true or false and exit 1 for every failure

## Decision Outcome

Chosen option: "Switch pairs and documented exit codes", because scripts can then rely on the grammar and the result. On/off settings are `--x` and `--no-x`. `--output` names a file and `--output-dir` a directory. A key is read from
`--api-key-file` or the environment, never from an argument. Exit codes are 0 success, 1 failure, 2 usage, 3 partial
batch, 4 missing dependency or model and 5 invalid configuration.

### Consequences

* Good, because scripts can branch on the exit code.
* Bad, because 1.x command lines have to be rewritten; the migration guide lists the changes.

### Confirmation

CLI tests assert the flags and the exit code of each failure class.

## Pros and Cons of the Options

### Switch pairs and documented exit codes

* Good, because the grammar is the usual one.
* Bad, because it breaks 1.x scripts.

### Keep flags that take true or false and exit 1 for every failure

* Good, because nothing breaks.
* Bad, because a failure cannot be classified and keys stay visible to other users.

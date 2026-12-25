---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Read server settings from a named config file and fail startup closed

## Context and Problem Statement

Server settings decide what a server accepts and reads, so an operator has to know where they come from, and a
deployment has to learn when startup cannot complete. Which sources may set server settings?

## Considered Options

* Apply discovered server tables
* Ignore them silently
* Accept them only from a file named with `--config`, and refuse a discovered one

## Decision Outcome

Chosen option: "Accept them only from a file named with `--config`, and refuse a discovered one", because the
operator then sees which file configures the server.

* `serve` and `mcp` read `[server]` and `[mcp]` only from the named file. A discovered file that sets the command's
  table is an error naming the file.
* Precedence is flag, environment, file.
* A failed or panicked warm-up drains the server and exits non-zero.
* A bind host may be a name; every address it resolves to has to pass the check for an unauthenticated bind.

### Consequences

* Good, because a deployment with a broken model download restarts instead of staying unready.
* Bad, because users with server tables in a discovered file have to add `--config`.

### Confirmation

* `crates/xberg-cli/tests/config_file_tables_test.rs`.
* `should_stop_the_server_when_a_family_fails_to_warm` in `crates/xberg/src/api/startup.rs`.

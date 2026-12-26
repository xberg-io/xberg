---
status: accepted
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Bound server requests and connections by default

## Context and Problem Statement

With no settings, a request, a connection sending its headers or body and a shutdown had no time bound, and a
request had no input-count bound. What are the defaults?

## Considered Options

* Unlimited defaults with documented variables
* `axum::serve` with a deadline layer
* Bounded defaults with an accept loop of our own

## Decision Outcome

Chosen option: "Bounded defaults with an accept loop of our own", because `axum::serve` exposes neither a
header-read timeout nor a drain deadline.

* 300 seconds for a request, body read included; 64 inputs for a request or MCP batch; 30 seconds to read headers;
  30 seconds to drain. `0` removes the deadline and the input limit.
* The server job timeout bounds every asynchronous job; a request can only shorten it.
* MCP over HTTP uses the REST body limit, authentication, deadline and serve loop. Extraction tool calls also hold a
  tool slot under the deadline; cache warming holds a slot only.

### Consequences

* Good, because a slow or stuck client cannot hold a server without limit.
* Bad, because long jobs have to raise the deadline or use the asynchronous route, and larger batches have to raise
  the input limit.
* Bad, because idle keep-alive connections are closed, and the server speaks HTTP/1 only.

### Confirmation

* `should_close_a_rest_connection_after_the_header_read_timeout` and
  `should_end_the_rest_server_at_the_drain_deadline` in `crates/xberg/src/api/startup.rs`.

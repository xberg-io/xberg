---
status: proposed
date: 2026-12-25
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Put the API under v2 and the admin routes behind their own token

## Context and Problem Statement

Extraction, cache maintenance and metrics shared one namespace and one credential, so every API client could clear the
cache. How are the routes laid out and who may call them?

## Decision Drivers

* Changing the cache is a separate privilege from extracting.
* Route shapes can change in a later version.
* Third-party clients of the OpenWebUI and Docling routes keep their paths.

## Considered Options

* A /v2 prefix and a separate admin token
* One token for every route
* Unversioned routes

## Decision Outcome

Chosen option: "A /v2 prefix and a separate admin token", because it keeps the cache out of reach of API clients. Native routes are under `/v2`; cache and metrics routes are under `/admin` and take `XBERG_ADMIN_TOKEN`, with no
fallback to the API token. `/health`, `/ready` and the compatibility routes stay at the root, the latter behind the
`api-compat` feature.

### Consequences

* Good, because an API client cannot change the cache.
* Bad, because every client has to move to the new paths, and metrics scrapers need the admin token.

### Confirmation

Router and OpenAPI tests assert the paths, the status of each credential and the feature gate.

## Pros and Cons of the Options

### A /v2 prefix and a separate admin token

* Good, because the two privileges can be handed out separately.
* Bad, because operators manage a second secret.

### One token for every route

* Good, because there is one secret.
* Bad, because any client can clear or warm the cache.

### Unversioned routes

* Good, because clients keep their paths.
* Bad, because a later change of shape has nowhere to go.

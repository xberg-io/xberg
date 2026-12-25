---
status: accepted
date: 2026-12-24
decision-makers:
  - Xberg maintainers
consulted: []
informed: []
---

# Fail the Helm render for configurations that cannot start or scale

## Context and Problem Statement

The default `helm install` produced a pod that exited at startup, because the server refuses a non-loopback bind with
no token and no opt-out. The chart also rendered several replicas over a `ReadWriteOnce` cache volume, and autoscaling
with the `Recreate` strategy.

## Considered Options

* Fail the render until the user names a token Secret or opts out of authentication, and reject replica settings the cache cannot serve, keeping the cache and rollout defaults.
* Generate a random token Secret by default.
* Default to an ephemeral cache with `RollingUpdate`.

## Decision Outcome

Chosen option: "Fail the render and keep the cache and rollout defaults", because a generated Secret changes on every
`helm template` and hides the token from the operator, and rejecting the combinations that cannot work keeps the
persistent cache for the single-replica default.

### Consequences

* Good, because a configuration that would crash-loop or hang a rollout fails at render time with the fix named.
* Bad, because an install with stock values now needs a token Secret or an opt-out.
* Bad, because the default deployment keeps one replica and has downtime on every upgrade.
* Bad, because the chart cannot read the keys behind `envFrom` and trusts a non-empty list.

### Confirmation

`scripts/tests/bats/helm_chart.bats` renders the rejected and accepted value sets against
`charts/xberg/templates/_helpers.tpl`.
